#![cfg(windows)]
//! Native video renderer: Media Foundation `IMFMediaEngine` (hardware decode via
//! the DXGI device manager) presented on a D3D11 flip-model swapchain.
//!
//! Two playback strategies, chosen by config:
//! - crossfade off: one engine, `SetLoop(true)`, frames transferred straight to
//!   the backbuffer (gapless, cheapest path).
//! - crossfade on: two engines on the same file, each `SetLoop(false)`. The
//!   standby engine pre-rolls at t=0; `fade` seconds before the end both frames
//!   are blended by a pixel shader, then roles swap.
//!
//! Runs a dedicated render thread per wallpaper window. Commands flow in over a
//! channel; `recv_timeout` doubles as the frame-pacing sleep. Frames are deduped
//! by presentation timestamp because `OnVideoStreamTick`'s S_FALSE ("no new
//! frame") is not distinguishable through the `windows` crate mapping.

use super::dx;
use super::park::{ParkAction, ParkTimer};
use super::Renderer;
use crate::config::Crossfade;
use crate::monitors::Rect;
use crate::wallpaper_layer;
use std::path::Path;
use std::sync::mpsc;
use std::sync::mpsc::{sync_channel, Receiver, Sender, SyncSender};
use std::time::Duration;
use tauri::AppHandle;
use windows::core::{implement, BSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::IDXGISwapChain1;
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFMediaEngine, IMFMediaEngineClassFactory, IMFMediaEngineNotify,
    IMFMediaEngineNotify_Impl, MFCreateAttributes, MFShutdown, MFStartup,
    MFVideoNormalizedRect, CLSID_MFMediaEngineClassFactory, MF_MEDIA_ENGINE_CALLBACK,
    MF_MEDIA_ENGINE_DXGI_MANAGER, MF_MEDIA_ENGINE_EVENT_ERROR,
    MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, MF_VERSION,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

enum Cmd {
    Suspend,
    Resume,
    Resize(u32, u32),
    Stop,
}

#[implement(IMFMediaEngineNotify)]
struct Notify {
    app: AppHandle,
    src: String,
}

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, _p1: usize, p2: u32) -> windows::core::Result<()> {
        if event == MF_MEDIA_ENGINE_EVENT_ERROR.0 as u32 {
            let (app, src, code) = (self.app.clone(), self.src.clone(), p2);
            // Notification off the MF callback thread.
            std::thread::spawn(move || {
                crate::notify(&app, &format!("video failed: {src} (MF error {code:#x})"));
            });
        }
        Ok(())
    }
}

fn file_url(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    if s.starts_with("//") {
        format!("file:{s}") // UNC: file://server/share/...
    } else {
        format!("file:///{s}")
    }
}

struct EngineHandles {
    engine: IMFMediaEngine,
    _notify: IMFMediaEngineNotify,
}

fn create_engine(
    gpu: &dx::Gpu,
    app: &AppHandle,
    url: &str,
    looping: bool,
    autoplay: bool,
) -> anyhow::Result<EngineHandles> {
    unsafe {
        let notify: IMFMediaEngineNotify =
            Notify { app: app.clone(), src: url.to_string() }.into();
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 3)?;
        let attrs = attrs.ok_or_else(|| anyhow::anyhow!("no attributes"))?;
        attrs.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
        attrs.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &gpu.dxgi_manager)?;
        attrs.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;
        let factory: IMFMediaEngineClassFactory =
            CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
        let engine = factory.CreateInstance(0, &attrs)?;
        engine.SetMuted(true)?;
        engine.SetLoop(looping)?;
        engine.SetAutoPlay(autoplay)?;
        engine.SetSource(&BSTR::from(url))?;
        Ok(EngineHandles { engine, _notify: notify })
    }
}

/// Center-crop source rect so the video covers `win` without letterboxing.
fn cover_src_rect(video_w: u32, video_h: u32, win_w: u32, win_h: u32) -> MFVideoNormalizedRect {
    let (vw, vh, ww, wh) = (video_w as f32, video_h as f32, win_w as f32, win_h as f32);
    if vw <= 0.0 || vh <= 0.0 || ww <= 0.0 || wh <= 0.0 {
        return MFVideoNormalizedRect { left: 0.0, top: 0.0, right: 1.0, bottom: 1.0 };
    }
    let video_aspect = vw / vh;
    let win_aspect = ww / wh;
    if video_aspect > win_aspect {
        let visible = win_aspect / video_aspect;
        let margin = (1.0 - visible) / 2.0;
        MFVideoNormalizedRect { left: margin, top: 0.0, right: 1.0 - margin, bottom: 1.0 }
    } else {
        let visible = video_aspect / win_aspect;
        let margin = (1.0 - visible) / 2.0;
        MFVideoNormalizedRect { left: 0.0, top: margin, right: 1.0, bottom: 1.0 - margin }
    }
}

/// One engine's transfer target for the crossfade path.
struct EngineSurface {
    tex: ID3D11Texture2D,
    srv: windows::Win32::Graphics::Direct3D11::ID3D11ShaderResourceView,
    last_pts: i64,
    has_frame: bool,
}

struct FadeState {
    engines: [EngineHandles; 2],
    surfaces: Option<[EngineSurface; 2]>, // created when native size known
    active: usize,
    fading: bool,
    fade_secs: f64,
    video_size: (u32, u32),
}

enum Mode {
    Single(EngineHandles),
    Fade(Box<FadeState>, dx::Quad),
    /// Engines shut down; window + swapchain (last frame) kept alive.
    Parked { saved_pos: f64 },
}

fn build_mode(
    gpu: &dx::Gpu,
    app: &AppHandle,
    url: &str,
    crossfade: &Crossfade,
) -> anyhow::Result<Mode> {
    Ok(if crossfade.enabled {
        let a = create_engine(gpu, app, url, false, true)?;
        let b = create_engine(gpu, app, url, false, false)?;
        let quad = dx::Quad::new(&gpu.device)?;
        Mode::Fade(
            Box::new(FadeState {
                engines: [a, b],
                surfaces: None,
                active: 0,
                fading: false,
                fade_secs: crossfade.seconds.max(0.2) as f64,
                video_size: (0, 0),
            }),
            quad,
        )
    } else {
        Mode::Single(create_engine(gpu, app, url, true, true)?)
    })
}

/// Save the active engine's clock and shut everything down. The swapchain
/// keeps its last frame on the wallpaper window.
fn park_mode(mode: &mut Mode) {
    let saved_pos = unsafe {
        match &*mode {
            Mode::Single(e) => {
                let t = e.engine.GetCurrentTime();
                let _ = e.engine.Shutdown();
                t
            }
            Mode::Fade(fs, _) => {
                let t = fs.engines[fs.active].engine.GetCurrentTime();
                for e in &fs.engines {
                    let _ = e.engine.Shutdown();
                }
                t
            }
            Mode::Parked { saved_pos } => *saved_pos,
        }
    };
    tracing::info!("video parked at {saved_pos:.1}s; media engines released");
    *mode = Mode::Parked { saved_pos };
}

/// Rebuild engines after a park and seek back. A failed seek just means the
/// loop restarts from 0 — harmless for a looping wallpaper.
fn unpark_mode(
    mode: &mut Mode,
    gpu: &dx::Gpu,
    app: &AppHandle,
    url: &str,
    crossfade: &Crossfade,
) {
    let Mode::Parked { saved_pos } = *mode else { return };
    match build_mode(gpu, app, url, crossfade) {
        Ok(fresh) => {
            unsafe {
                match &fresh {
                    Mode::Single(e) => {
                        let _ = e.engine.SetCurrentTime(saved_pos);
                    }
                    Mode::Fade(fs, _) => {
                        let _ = fs.engines[0].engine.SetCurrentTime(saved_pos);
                    }
                    Mode::Parked { .. } => {}
                }
            }
            tracing::info!("video engines rebuilt; resuming at {saved_pos:.1}s");
            *mode = fresh;
        }
        Err(e) => {
            tracing::error!("failed to rebuild video engines: {e}");
            crate::notify(app, &format!("wallpaper failed to resume: {url}"));
            // Stays Parked (last frame on screen). The next suspend/resume
            // cycle or a config re-apply retries the rebuild.
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_thread(
    hwnd_raw: isize,
    app: AppHandle,
    url: String,
    crossfade: Crossfade,
    rx: Receiver<Cmd>,
    ready: SyncSender<anyhow::Result<()>>,
    mut w: u32,
    mut h: u32,
) {
    let hwnd = HWND(hwnd_raw as *mut _);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let setup = (|| -> anyhow::Result<(dx::Gpu, IDXGISwapChain1, Mode)> {
        unsafe { MFStartup(MF_VERSION, 0)? };
        let gpu = dx::create_device()?;
        let sc = dx::create_swapchain(&gpu.device, hwnd, w, h)?;
        let mode = build_mode(&gpu, &app, &url, &crossfade)?;
        Ok((gpu, sc, mode))
    })();
    let (gpu, swapchain, mut mode) = match setup {
        Ok(v) => {
            let _ = ready.send(Ok(()));
            v
        }
        Err(e) => {
            let _ = ready.send(Err(e));
            unsafe { CoUninitialize() };
            return;
        }
    };

    let mut last_pts: i64 = i64::MIN;
    let mut src_rect: Option<MFVideoNormalizedRect> = None;
    let mut park = ParkTimer::new();

    'outer: loop {
        let cmd = if park.is_idle() {
            // Parked: nothing to render, nothing to time — block until a command.
            rx.recv().map_err(|_| ()).map(Some)
        } else if park.is_suspended() {
            // Paused: wake once per second to drive the park timer.
            match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(c) => Ok(Some(c)),
                Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
                Err(mpsc::RecvTimeoutError::Disconnected) => Err(()),
            }
        } else {
            match rx.recv_timeout(Duration::from_millis(4)) {
                Ok(c) => Ok(Some(c)),
                Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
                Err(mpsc::RecvTimeoutError::Disconnected) => Err(()),
            }
        };
        let cmd = match cmd {
            Ok(c) => c,
            Err(()) => break 'outer,
        };
        match cmd {
            Some(Cmd::Stop) => break 'outer,
            Some(Cmd::Suspend) => {
                if park.on_suspend() == ParkAction::Pause {
                    unsafe {
                        match &mode {
                            Mode::Single(e) => {
                                let _ = e.engine.Pause();
                            }
                            Mode::Fade(fs, _) => {
                                for e in &fs.engines {
                                    let _ = e.engine.Pause();
                                }
                            }
                            Mode::Parked { .. } => {}
                        }
                    }
                }
                continue;
            }
            Some(Cmd::Resume) => match park.on_resume() {
                ParkAction::Play => unsafe {
                    match &mode {
                        Mode::Single(e) => {
                            let _ = e.engine.Play();
                        }
                        Mode::Fade(fs, _) => {
                            // Only the active engine resumes; standby stays parked
                            // unless we were mid-fade.
                            let _ = fs.engines[fs.active].engine.Play();
                            if fs.fading {
                                let _ = fs.engines[1 - fs.active].engine.Play();
                            }
                        }
                        Mode::Parked { .. } => {}
                    }
                },
                ParkAction::Rebuild => {
                    unpark_mode(&mut mode, &gpu, &app, &url, &crossfade);
                    last_pts = i64::MIN;
                }
                _ => {}
            },
            Some(Cmd::Resize(nw, nh)) => {
                w = nw.max(8);
                h = nh.max(8);
                unsafe {
                    let _ = swapchain.ResizeBuffers(2, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, Default::default());
                }
                src_rect = None;
            }
            None => {
                if park.on_tick() == ParkAction::Park {
                    park_mode(&mut mode);
                }
            }
        }
        if park.is_suspended() {
            continue;
        }
        match &mut mode {
            // Only reachable if a rebuild failed (parked mode + active timer);
            // nothing to render until something retries the rebuild.
            Mode::Parked { .. } => {}
            Mode::Single(eng) => unsafe {
                if let Ok(pts) = eng.engine.OnVideoStreamTick() {
                    if pts != last_pts {
                        last_pts = pts;
                        if src_rect.is_none() {
                            let (mut vw, mut vh) = (0u32, 0u32);
                            if eng.engine.GetNativeVideoSize(Some(&mut vw), Some(&mut vh)).is_ok() && vw > 0 {
                                src_rect = Some(cover_src_rect(vw, vh, w, h));
                            }
                        }
                        if let Ok(back) = swapchain.GetBuffer::<ID3D11Texture2D>(0) {
                            let dst = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
                            let src = src_rect.unwrap_or(MFVideoNormalizedRect {
                                left: 0.0, top: 0.0, right: 1.0, bottom: 1.0,
                            });
                            if eng.engine.TransferVideoFrame(&back, Some(&src), &dst, None).is_ok() {
                                let _ = swapchain.Present(1, Default::default());
                            }
                        }
                    }
                }
            },
            Mode::Fade(fs, quad) => unsafe {
                // Lazily create per-engine surfaces once the video size is known.
                if fs.surfaces.is_none() {
                    let (mut vw, mut vh) = (0u32, 0u32);
                    if fs.engines[0].engine.GetNativeVideoSize(Some(&mut vw), Some(&mut vh)).is_ok() && vw > 0 {
                        fs.video_size = (vw, vh);
                        let mk = |gpu: &dx::Gpu| -> anyhow::Result<EngineSurface> {
                            let (tex, srv) = dx::create_video_texture(&gpu.device, vw, vh)?;
                            Ok(EngineSurface { tex, srv, last_pts: i64::MIN, has_frame: false })
                        };
                        match (mk(&gpu), mk(&gpu)) {
                            (Ok(s0), Ok(s1)) => fs.surfaces = Some([s0, s1]),
                            _ => continue,
                        }
                    } else {
                        continue;
                    }
                }
                let Some(surfaces) = fs.surfaces.as_mut() else { continue };

                // Transfer any new frames into the per-engine textures.
                let mut fresh = false;
                let (vw, vh) = fs.video_size;
                let full = RECT { left: 0, top: 0, right: vw as i32, bottom: vh as i32 };
                for (i, surf) in surfaces.iter_mut().enumerate() {
                    let run = i == fs.active || fs.fading;
                    if !run {
                        continue;
                    }
                    if let Ok(pts) = fs.engines[i].engine.OnVideoStreamTick() {
                        if pts != surf.last_pts {
                            surf.last_pts = pts;
                            if fs.engines[i].engine.TransferVideoFrame(&surf.tex, None, &full, None).is_ok() {
                                surf.has_frame = true;
                                fresh = true;
                            }
                        }
                    }
                }

                // Fade state machine driven by the active engine's clock.
                let active = fs.active;
                let eng_a = &fs.engines[active].engine;
                let dur = eng_a.GetDuration();
                let t = eng_a.GetCurrentTime();
                let mut mixv = 0.0f32;
                if dur.is_finite() && dur > fs.fade_secs * 2.0 {
                    let remaining = (dur - t).max(0.0);
                    if !fs.fading && remaining <= fs.fade_secs {
                        fs.fading = true;
                        let standby = &fs.engines[1 - active].engine;
                        let _ = standby.SetCurrentTime(0.0);
                        let _ = standby.Play();
                    }
                    if fs.fading {
                        mixv = (1.0 - remaining / fs.fade_secs).clamp(0.0, 1.0) as f32;
                        let standby_ready = surfaces[1 - active].has_frame;
                        let ended = fs.engines[active].engine.IsEnded().as_bool();
                        if (mixv >= 1.0 || ended) && standby_ready {
                            // Swap roles; park the old engine back at zero.
                            let old = &fs.engines[active].engine;
                            let _ = old.Pause();
                            let _ = old.SetCurrentTime(0.0);
                            surfaces[active].has_frame = false;
                            surfaces[active].last_pts = i64::MIN;
                            fs.active = 1 - active;
                            fs.fading = false;
                            mixv = 0.0;
                        }
                    }
                }

                if fresh && surfaces[fs.active].has_frame {
                    if src_rect.is_none() {
                        src_rect = Some(cover_src_rect(vw, vh, w, h));
                    }
                    let s = src_rect.unwrap();
                    let uvrect = [s.left, s.top, s.right - s.left, s.bottom - s.top];
                    if let Ok(back) = swapchain.GetBuffer::<ID3D11Texture2D>(0) {
                        let mut rtv = None;
                        if gpu.device.CreateRenderTargetView(&back, None, Some(&mut rtv)).is_ok() {
                            let rtv = rtv.unwrap();
                            // While fading, blend active → standby; otherwise solo.
                            let (a, b) = (fs.active, 1 - fs.active);
                            let draw_mix = if fs.fading { mixv } else { 0.0 };
                            let (sa, sb) = (&surfaces[a], &surfaces[b]);
                            let sb_srv = if sb.has_frame { &sb.srv } else { &sa.srv };
                            if quad
                                .draw(&gpu.context, &rtv, &sa.srv, sb_srv, draw_mix, uvrect, w, h)
                                .is_ok()
                            {
                                let _ = swapchain.Present(1, Default::default());
                            }
                        }
                    }
                }
            },
        }
    }
    unsafe {
        match &mode {
            Mode::Single(e) => {
                let _ = e.engine.Shutdown();
            }
            Mode::Fade(fs, _) => {
                for e in &fs.engines {
                    let _ = e.engine.Shutdown();
                }
            }
            Mode::Parked { .. } => {}
        }
        drop(mode);
        let _ = MFShutdown();
        CoUninitialize();
    }
}

fn hw(raw: isize) -> HWND {
    HWND(raw as *mut _)
}

pub struct VideoRenderer {
    window: tauri::window::Window,
    hwnd: isize,
    host: isize, // 0 in windowed debug mode
    tx: Sender<Cmd>,
    thread: Option<std::thread::JoinHandle<()>>,
    suspended: bool,
}

impl VideoRenderer {
    /// Creates a raw (webview-less) window, attaches it to the wallpaper layer,
    /// and starts the render thread. `windowed` skips the wallpaper attach for
    /// debugging (`--windowed`).
    pub fn new(
        app: &AppHandle,
        label: &str,
        path: &Path,
        rect: Rect,
        crossfade: Crossfade,
        windowed: bool,
    ) -> anyhow::Result<Self> {
        let window = tauri::window::WindowBuilder::new(app, label)
            .decorations(false)
            .resizable(false)
            .shadow(false)
            .skip_taskbar(!windowed)
            .focused(false)
            .visible(true)
            .position(rect.x as f64, rect.y as f64)
            .inner_size(rect.w as f64, rect.h as f64)
            .build()?;
        let hwnd = HWND(window.hwnd()?.0);
        let host = if windowed {
            0isize
        } else {
            let host = wallpaper_layer::attach(hwnd)?;
            wallpaper_layer::position(hwnd, host, rect)?;
            host.0 as isize
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let (ready_tx, ready_rx) = sync_channel(1);
        let url = file_url(path);
        let (w, h) = (rect.w as u32, rect.h as u32);
        let hwnd_raw = hwnd.0 as isize;
        let cf = crossfade.clone();
        let app = app.clone();
        let thread = std::thread::Builder::new()
            .name(format!("video-{label}"))
            .spawn(move || render_thread(hwnd_raw, app, url, cf, rx, ready_tx, w, h))?;
        ready_rx
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| anyhow::anyhow!("video render thread did not start"))??;
        Ok(VideoRenderer {
            window,
            hwnd: hwnd.0 as isize,
            host,
            tx,
            thread: Some(thread),
            suspended: false,
        })
    }
}

impl Renderer for VideoRenderer {
    fn suspend(&mut self) {
        if !self.suspended {
            self.suspended = true;
            let _ = self.tx.send(Cmd::Suspend);
        }
    }

    fn resume(&mut self) {
        if self.suspended {
            self.suspended = false;
            let _ = self.tx.send(Cmd::Resume);
        }
    }

    fn resize(&mut self, rect: Rect) {
        if self.host != 0 {
            let _ = wallpaper_layer::position(hw(self.hwnd), hw(self.host), rect);
        }
        let _ = self.tx.send(Cmd::Resize(rect.w as u32, rect.h as u32));
    }

    fn hwnd(&self) -> isize {
        self.hwnd
    }

    fn host_alive(&self) -> bool {
        self.host == 0 || wallpaper_layer::host_alive(hw(self.host))
    }

    fn reattach(&mut self, rect: Rect) -> anyhow::Result<()> {
        if self.host == 0 {
            return Ok(());
        }
        let host = wallpaper_layer::attach(hw(self.hwnd))?;
        self.host = host.0 as isize;
        wallpaper_layer::position(hw(self.hwnd), host, rect)
    }

    fn destroy(mut self: Box<Self>) {
        let _ = self.tx.send(Cmd::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if self.host != 0 {
            wallpaper_layer::detach(hw(self.hwnd));
        }
        let _ = self.window.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_crop_wide_video_narrow_window_crops_sides() {
        let r = cover_src_rect(3840, 1600, 1920, 1080); // 2.4:1 video on 16:9 window
        assert!(r.left > 0.0 && r.right < 1.0);
        assert_eq!(r.top, 0.0);
        assert_eq!(r.bottom, 1.0);
        assert!((r.right - r.left - (16.0 / 9.0) / 2.4).abs() < 0.01);
    }

    #[test]
    fn cover_crop_matching_aspect_is_full_frame() {
        let r = cover_src_rect(3840, 2160, 1920, 1080);
        assert_eq!((r.left, r.top, r.right, r.bottom), (0.0, 0.0, 1.0, 1.0));
    }

    #[test]
    fn file_url_forms() {
        assert_eq!(file_url(Path::new("C:\\v\\a.mp4")), "file:///C:/v/a.mp4");
        assert_eq!(
            file_url(Path::new("\\\\wsl.localhost\\Ubuntu\\home\\a.mp4")),
            "file://wsl.localhost/Ubuntu/home/a.mp4"
        );
    }
}
