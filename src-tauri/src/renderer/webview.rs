#![cfg(windows)]
//! WebView2-backed renderer for HTML files and URLs.
//!
//! Local HTML is served through the `wp://` custom protocol (Windows form:
//! `http://wp.localhost/...`), rooted at the HTML file's directory so relative
//! assets resolve. The root for each wallpaper webview is looked up by webview
//! label in [`WpRoots`].

use super::Renderer;
use crate::config::{Source, SourceKind};
use crate::monitors::Rect;
use crate::wallpaper_layer;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2Controller, ICoreWebView2_3};
use webview2_com::TrySuspendCompletedHandler;
use windows::core::Interface;
use windows::Win32::Foundation::HWND;

/// label → directory served as that webview's `wp://` root.
#[derive(Default)]
pub struct WpRoots(pub Mutex<HashMap<String, PathBuf>>);

/// Serve `wp://` requests. Registered once on the Tauri builder.
pub fn protocol_handler(
    ctx: tauri::UriSchemeContext<'_, tauri::Wry>,
    request: tauri::http::Request<Vec<u8>>,
) -> tauri::http::Response<Vec<u8>> {
    let label = ctx.webview_label().to_string();
    let roots = ctx.app_handle().state::<WpRoots>();
    let root = roots.0.lock().unwrap().get(&label).cloned();
    let respond = |status: u16, body: Vec<u8>, mime: &str| {
        tauri::http::Response::builder()
            .status(status)
            .header("Content-Type", mime)
            .header("Access-Control-Allow-Origin", "*")
            .body(body)
            .unwrap()
    };
    let Some(root) = root else {
        return respond(404, b"no root for webview".to_vec(), "text/plain");
    };
    let path = request.uri().path().trim_start_matches('/');
    let path = percent_decode(path);
    let full = root.join(&path);
    // Containment: no escaping the wallpaper's directory.
    let canon_root = root.canonicalize().unwrap_or(root.clone());
    match full.canonicalize() {
        Ok(canon) if canon.starts_with(&canon_root) => match std::fs::read(&canon) {
            Ok(bytes) => {
                let mime = mime_for(&canon);
                respond(200, bytes, mime)
            }
            Err(_) => respond(404, b"not found".to_vec(), "text/plain"),
        },
        _ => respond(403, b"forbidden".to_vec(), "text/plain"),
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) =
                ((b[i + 1] as char).to_digit(16), (b[i + 2] as char).to_digit(16))
            {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn mime_for(path: &std::path::Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "json" => "application/json",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        _ => "application/octet-stream",
    }
}

fn hw(raw: isize) -> HWND {
    HWND(raw as *mut _)
}

pub struct WebViewRenderer {
    window: WebviewWindow,
    host: isize,
    hwnd: isize,
    suspended: bool,
}

impl WebViewRenderer {
    pub fn new(app: &AppHandle, label: &str, source: &Source, rect: Rect) -> anyhow::Result<Self> {
        let url = match source.kind {
            SourceKind::Url => WebviewUrl::External(source.path_or_url.parse()?),
            SourceKind::Html => {
                let file = PathBuf::from(&source.path_or_url);
                let dir = file
                    .parent()
                    .ok_or_else(|| anyhow::anyhow!("html path has no parent dir"))?
                    .to_path_buf();
                let name = file
                    .file_name()
                    .ok_or_else(|| anyhow::anyhow!("html path has no file name"))?
                    .to_string_lossy()
                    .into_owned();
                app.state::<WpRoots>().0.lock().unwrap().insert(label.to_string(), dir);
                WebviewUrl::External(format!("http://wp.localhost/{name}").parse()?)
            }
            SourceKind::Video => anyhow::bail!("video sources use the native renderer"),
        };
        let window = WebviewWindowBuilder::new(app, label, url)
            .decorations(false)
            // Resizable undecorated windows get an invisible 8px resize-border
            // inset on the webview — visible as gaps at the screen edges.
            .resizable(false)
            .shadow(false)
            .skip_taskbar(true)
            .focused(false)
            .visible(true)
            .position(rect.x as f64, rect.y as f64)
            .inner_size(rect.w as f64, rect.h as f64)
            .build()?;
        let hwnd = HWND(window.hwnd()?.0);
        let host = wallpaper_layer::attach(hwnd)?;
        wallpaper_layer::position(hwnd, host, rect)?;
        Ok(WebViewRenderer { window, host: host.0 as isize, hwnd: hwnd.0 as isize, suspended: false })
    }

    fn with_controller(&self, f: impl FnOnce(&ICoreWebView2Controller) + Send + 'static) {
        let _ = self.window.with_webview(move |platform| {
            let controller = platform.controller();
            f(&controller);
        });
    }
}

impl Renderer for WebViewRenderer {
    fn suspend(&mut self) {
        if self.suspended {
            return;
        }
        self.suspended = true;
        self.with_controller(|controller| unsafe {
            let _ = controller.SetIsVisible(false);
            if let Ok(wv2) = controller.CoreWebView2() {
                if let Ok(wv3) = wv2.cast::<ICoreWebView2_3>() {
                    let handler = TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(())));
                    let _ = wv3.TrySuspend(&handler);
                }
            }
        });
    }

    fn resume(&mut self) {
        if !self.suspended {
            return;
        }
        self.suspended = false;
        self.with_controller(|controller| unsafe {
            if let Ok(wv2) = controller.CoreWebView2() {
                if let Ok(wv3) = wv2.cast::<ICoreWebView2_3>() {
                    let _ = wv3.Resume();
                }
            }
            let _ = controller.SetIsVisible(true);
        });
    }

    fn resize(&mut self, rect: Rect) {
        let _ = wallpaper_layer::position(hw(self.hwnd), hw(self.host), rect);
    }

    fn hwnd(&self) -> isize {
        self.hwnd
    }

    fn host_alive(&self) -> bool {
        wallpaper_layer::host_alive(hw(self.host))
    }

    fn reattach(&mut self, rect: Rect) -> anyhow::Result<()> {
        let host = wallpaper_layer::attach(hw(self.hwnd))?;
        self.host = host.0 as isize;
        wallpaper_layer::position(hw(self.hwnd), host, rect)
    }

    fn destroy(self: Box<Self>) {
        wallpaper_layer::detach(hw(self.hwnd));
        let _ = self.window.destroy();
    }
}
