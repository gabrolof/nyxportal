pub mod config;
pub mod monitors;
#[cfg(windows)]
pub mod activity;
#[cfg(windows)]
pub mod engine;
#[cfg(windows)]
pub mod logging;
#[cfg(windows)]
pub mod renderer;
#[cfg(windows)]
pub mod wallpaper_layer;

use std::sync::atomic::AtomicBool;
use std::sync::Mutex;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};

pub struct AppState {
    pub config: Mutex<config::Config>,
    #[cfg(windows)]
    pub engine: Mutex<engine::Engine>,
    pub manual_pause: AtomicBool,
}

fn show_settings(app: &AppHandle) -> tauri::Result<()> {
    if let Some(w) = app.get_webview_window("settings") {
        w.show()?;
        w.set_focus()?;
        return Ok(());
    }

    let window = WebviewWindowBuilder::new(
        app,
        "settings",
        WebviewUrl::App("settings.html".into()),
    )
    .title("nyxportal")
    .inner_size(860.0, 620.0)
    .resizable(true)
    .visible(true)
    .build()?;
    window.center()?;
    window.set_focus()?;
    Ok(())
}

/// Toast + log for user-visible failures.
pub fn notify(app: &AppHandle, body: &str) {
    use tauri_plugin_notification::NotificationExt;
    tracing::warn!("{body}");
    let _ = app.notification().builder().title("nyxportal").body(body).show();
}

/// Attach a solid-color proof window behind the desktop icons (debug: `--attach-test`).
#[cfg(windows)]
fn attach_test(app: &AppHandle) -> anyhow::Result<()> {
    use windows::Win32::Foundation::HWND;
    let primary = primary_monitor()?;
    let window = tauri::WebviewWindowBuilder::new(
        app,
        "wp-test",
        tauri::WebviewUrl::App("solid.html".into()),
    )
    .decorations(false)
    .resizable(false)
    .shadow(false)
    .skip_taskbar(true)
    .focused(false)
    .build()?;
    let hwnd = HWND(window.hwnd()?.0);
    let host = wallpaper_layer::attach(hwnd)?;
    wallpaper_layer::position(hwnd, host, primary.rect)?;
    println!("attach-test: attached under host {:?} at {:?}", host, primary.rect);
    Ok(())
}

#[cfg(windows)]
fn primary_monitor() -> anyhow::Result<monitors::Monitor> {
    let mons = monitors::enumerate();
    mons.iter()
        .find(|m| m.is_primary)
        .or(mons.first())
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("no monitors"))
}

fn is_video_path(p: &str) -> bool {
    let lower = p.to_ascii_lowercase();
    [".mp4", ".webm", ".mkv", ".mov"].iter().any(|e| lower.ends_with(e))
}

pub fn source_from_arg(arg: &str) -> config::Source {
    use config::{Source, SourceKind};
    let kind = if is_video_path(arg) {
        SourceKind::Video
    } else if arg.starts_with("http://") || arg.starts_with("https://") {
        SourceKind::Url
    } else {
        SourceKind::Html
    };
    Source { kind, path_or_url: arg.to_string() }
}

/// Debug harness: `--windowed <video>` plays a video in a normal window (no attach).
#[cfg(windows)]
fn windowed_video_test(app: &AppHandle, arg: &str, crossfade_secs: Option<f32>) -> anyhow::Result<()> {
    use config::Crossfade;
    let cf = Crossfade { enabled: crossfade_secs.is_some(), seconds: crossfade_secs.unwrap_or(2.0) };
    let rect = monitors::Rect { x: 100, y: 100, w: 1280, h: 720 };
    let r = renderer::video::VideoRenderer::new(
        app, "wp-windowed", std::path::Path::new(arg), rect, cf, true,
    )?;
    println!("windowed video harness running");
    std::mem::forget(Box::new(r) as Box<dyn renderer::Renderer>);
    Ok(())
}

// ---------- Settings UI commands (async: keep the main thread free of engine locks) ----------

#[cfg(windows)]
#[tauri::command]
async fn get_state(app: AppHandle) -> serde_json::Value {
    let state = app.state::<AppState>();
    let cfg = state.config.lock().unwrap().clone();
    let mons = monitors::enumerate();
    serde_json::json!({ "config": cfg, "monitors": mons })
}

#[cfg(windows)]
#[tauri::command]
async fn pick_file(app: AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .add_filter("Wallpapers", &["html", "htm", "mp4", "webm", "mkv", "mov"])
            .blocking_pick_file()
            .map(|p| p.to_string())
    })
    .await
    .ok()
    .flatten()
}

#[cfg(windows)]
fn apply_config(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let cfg = state.config.lock().unwrap().clone();
    let errs = state.engine.lock().unwrap().apply(app, &cfg);
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs
            .iter()
            .map(|(s, e)| format!("{}: {e}", s.path_or_url))
            .collect::<Vec<_>>()
            .join("; "))
    }
}

#[cfg(windows)]
#[tauri::command]
async fn apply_source(
    app: AppHandle,
    path_or_url: String,
    monitor_id: Option<String>,
) -> Result<(), String> {
    let src = source_from_arg(path_or_url.trim());
    {
        let state = app.state::<AppState>();
        let mut cfg = state.config.lock().unwrap();
        match monitor_id {
            Some(id) => {
                cfg.custom_assignments.insert(id, src.clone());
            }
            None => cfg.source = Some(src.clone()),
        }
        cfg.push_recent(src);
        let _ = cfg.save(&config::config_path());
    }
    apply_config(&app)
}

#[cfg(windows)]
#[tauri::command]
async fn set_mode(app: AppHandle, mode: String) -> Result<(), String> {
    {
        let state = app.state::<AppState>();
        let mut cfg = state.config.lock().unwrap();
        cfg.mode = match mode.as_str() {
            "mirror" => config::Mode::Mirror,
            "span" => config::Mode::Span,
            "custom" => config::Mode::Custom,
            other => return Err(format!("unknown mode {other}")),
        };
        let _ = cfg.save(&config::config_path());
    }
    apply_config(&app)
}

#[cfg(windows)]
#[tauri::command]
async fn set_crossfade(app: AppHandle, enabled: bool, seconds: f32) -> Result<(), String> {
    {
        let state = app.state::<AppState>();
        let mut cfg = state.config.lock().unwrap();
        cfg.crossfade = config::Crossfade { enabled, seconds: seconds.clamp(0.5, 10.0) };
        let _ = cfg.save(&config::config_path());
        // Crossfade lives inside the renderer; force a rebuild.
        state.engine.lock().unwrap().destroy_all();
    }
    apply_config(&app)
}

#[cfg(windows)]
#[tauri::command]
async fn set_toggles(
    app: AppHandle,
    run_on_startup: bool,
    start_minimized: bool,
    pause_on_fullscreen: bool,
) -> Result<(), String> {
    use tauri_plugin_autostart::ManagerExt;
    let state = app.state::<AppState>();
    {
        let mut cfg = state.config.lock().unwrap();
        cfg.run_on_startup = run_on_startup;
        cfg.start_minimized = start_minimized;
        cfg.pause_on_fullscreen = pause_on_fullscreen;
        let _ = cfg.save(&config::config_path());
    }
    let autolaunch = app.autolaunch();
    let res = if run_on_startup { autolaunch.enable() } else { autolaunch.disable() };
    res.map_err(|e| format!("autostart: {e}"))
}

/// Background maintenance: explorer-restart recovery + monitor hotplug.
#[cfg(windows)]
fn spawn_maintenance(app: AppHandle) {
    std::thread::Builder::new()
        .name("maintenance".into())
        .spawn(move || {
            let mut last_monitors = monitors::enumerate();
            let mut ticks = 0u64;
            loop {
                std::thread::sleep(std::time::Duration::from_secs(2));
                ticks += 1;
                let state = app.state::<AppState>();
                {
                    let eng = state.engine.lock().unwrap();
                    if eng.has_wallpapers() && !eng.hosts_alive() {
                        // explorer.exe restarted; give the new shell a moment.
                        drop(eng);
                        std::thread::sleep(std::time::Duration::from_secs(3));
                        let cfg = state.config.lock().unwrap().clone();
                        state.engine.lock().unwrap().recover(&app, &cfg);
                    }
                }
                // Display topology check every ~6 s.
                if ticks.is_multiple_of(3) {
                    let now = monitors::enumerate();
                    if now != last_monitors {
                        tracing::info!("display topology changed; re-applying wallpapers");
                        last_monitors = now;
                        let cfg = state.config.lock().unwrap().clone();
                        let mut eng = state.engine.lock().unwrap();
                        for (src, e) in eng.apply(&app, &cfg) {
                            notify(&app, &format!("wallpaper failed: {} ({e})", src.path_or_url));
                        }
                    }
                }
            }
        })
        .expect("spawn maintenance thread");
}

pub fn run_app() {
    #[cfg(windows)]
    let _log_guard = logging::init();
    tracing::info!("nyxportal starting");
    let builder = tauri::Builder::default();
    #[cfg(windows)]
    let builder = builder
        .manage(renderer::webview::WpRoots::default())
        .register_uri_scheme_protocol("wp", renderer::webview::protocol_handler);
    builder
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Err(e) = show_settings(app) {
                notify(app, &format!("failed to open settings: {e}"));
            }
        }))
        .invoke_handler({
            #[cfg(windows)]
            {
                tauri::generate_handler![
                    get_state,
                    pick_file,
                    apply_source,
                    set_mode,
                    set_crossfade,
                    set_toggles
                ]
            }
            #[cfg(not(windows))]
            {
                tauri::generate_handler![]
            }
        })
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .setup(|app| {
            let (cfg, corrupt) = config::Config::load_with_status(&config::config_path());
            if corrupt {
                notify(
                    app.handle(),
                    "config.json was invalid and has been reset (backup: config.json.bad)",
                );
            }
            app.manage(AppState {
                config: Mutex::new(cfg),
                #[cfg(windows)]
                engine: Mutex::new(engine::Engine::default()),
                manual_pause: AtomicBool::new(false),
            });

            let open = MenuItem::with_id(app, "open-settings", "Open settings", true, None::<&str>)?;
            let pause = MenuItem::with_id(app, "pause", "Pause", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &pause, &quit])?;
            let pause_item = pause.clone();
            TrayIconBuilder::with_id("main")
                .icon(app.default_window_icon().unwrap().clone())
                .menu(&menu)
                .show_menu_on_left_click(true)
                .on_menu_event(move |app, event| match event.id.as_ref() {
                    "open-settings" => {
                        if let Err(e) = show_settings(app) {
                            notify(app, &format!("failed to open settings: {e}"));
                        }
                    }
                    "pause" => {
                        #[cfg(windows)]
                        {
                            use std::sync::atomic::Ordering;
                            let state = app.state::<AppState>();
                            let paused = !state.manual_pause.load(Ordering::Relaxed);
                            state.manual_pause.store(paused, Ordering::Relaxed);
                            let _ = pause_item.set_text(if paused { "Resume" } else { "Pause" });
                            // Engine work off the main thread (menu events run on it).
                            let app = app.clone();
                            std::thread::spawn(move || {
                                let state = app.state::<AppState>();
                                let mut eng = state.engine.lock().unwrap();
                                if paused {
                                    eng.suspend_all();
                                } else {
                                    eng.resume_all();
                                }
                            });
                        }
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .build(app)?;

            #[cfg(windows)]
            {
                let args: Vec<String> = std::env::args().collect();
                let crossfade_secs = args
                    .iter()
                    .position(|a| a == "--crossfade")
                    .and_then(|i| args.get(i + 1))
                    .and_then(|s| s.parse::<f32>().ok());
                if args.iter().any(|a| a == "--attach-test") {
                    attach_test(app.handle())?;
                } else if let Some(i) = args.iter().position(|a| a == "--windowed") {
                    let arg = args.get(i + 1).cloned().ok_or("--windowed needs a value")?;
                    windowed_video_test(app.handle(), &arg, crossfade_secs)?;
                } else {
                    // Normal startup: --wp <source> overrides config for a one-off run.
                    let state = app.state::<AppState>();
                    if let Some(i) = args.iter().position(|a| a == "--wp") {
                        let arg = args.get(i + 1).cloned().ok_or("--wp needs a value")?;
                        let mut cfg = state.config.lock().unwrap();
                        cfg.source = Some(source_from_arg(&arg));
                        if let Some(secs) = crossfade_secs {
                            cfg.crossfade = config::Crossfade { enabled: true, seconds: secs };
                        }
                    }
                    let cfg = state.config.lock().unwrap().clone();
                    {
                        let mut eng = state.engine.lock().unwrap();
                        for (src, e) in eng.apply(app.handle(), &cfg) {
                            notify(app.handle(), &format!("wallpaper failed: {} ({e})", src.path_or_url));
                        }
                    }
                    if !cfg.start_minimized {
                        show_settings(app.handle())?;
                    }
                    spawn_maintenance(app.handle().clone());
                    activity::spawn_watcher(app.handle().clone());
                }
            }
            #[cfg(not(windows))]
            show_settings(app.handle())?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "settings" {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    // The settings WebView is intentionally short-lived. Destroying it
                    // releases the Chromium renderer/GPU process tree; the tray action
                    // recreates it on demand.
                    if let Err(e) = window.destroy() {
                        tracing::warn!("failed to destroy settings window: {e}");
                    }
                }
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running nyxportal");
}
