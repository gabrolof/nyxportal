#![cfg(windows)]
//! Auto-suspend when a game or fullscreen app runs.
//!
//! Polls once per second: `SHQueryUserNotificationState` (exclusive
//! fullscreen / presentation mode; NOT `QUNS_BUSY`, which false-positives on
//! taskbar hover-previews) OR'd with a foreground-coverage check that catches
//! borderless-windowed games (foreground window covering ≥99% of a monitor's
//! full bounds; shell processes, minimized windows, and cloaked windows
//! excluded). Two consecutive busy polls suspend the engine; two consecutive
//! quiet polls resume it. Manual pause (tray) always wins: the watcher never
//! resumes an engine the user paused.

use crate::monitors::Rect;
use crate::AppState;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tauri::{AppHandle, Manager};
use windows::Win32::Foundation::{CloseHandle, HWND, MAX_PATH, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic,
};

/// Fraction of `mon`'s area covered by `win` (0.0..=1.0).
fn coverage(win: Rect, mon: Rect) -> f64 {
    if mon.w <= 0 || mon.h <= 0 {
        return 0.0;
    }
    let ix = ((win.x + win.w).min(mon.x + mon.w) - win.x.max(mon.x)).max(0);
    let iy = ((win.y + win.h).min(mon.y + mon.h) - win.y.max(mon.y)).max(0);
    (ix as f64 * iy as f64) / (mon.w as f64 * mon.h as f64)
}

/// True when `win` covers ≥99% of any monitor's full bounds (incl. taskbar
/// area — that's what separates borderless/fullscreen from maximized).
/// 99%, not 95%: a maximized window minus a 48 px taskbar already covers
/// ~96%, while borderless games cover essentially 100%.
fn covers_any(win: Rect, mons: &[Rect]) -> bool {
    mons.iter().any(|m| coverage(win, *m) >= 0.99)
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Suspend,
    Resume,
}

/// 2-busy/2-quiet debounce so loading screens and window-style switches
/// don't flap the engine.
struct Debounce {
    busy_polls: u32,
    quiet_polls: u32,
    suspended: bool,
}

impl Debounce {
    fn new() -> Self {
        Debounce { busy_polls: 0, quiet_polls: 0, suspended: false }
    }

    fn tick(&mut self, busy: bool) -> Option<Action> {
        if busy {
            self.busy_polls += 1;
            self.quiet_polls = 0;
        } else {
            self.quiet_polls += 1;
            self.busy_polls = 0;
        }
        if busy && self.busy_polls >= 2 && !self.suspended {
            self.suspended = true;
            return Some(Action::Suspend);
        }
        if !busy && self.quiet_polls >= 2 && self.suspended {
            self.suspended = false;
            return Some(Action::Resume);
        }
        None
    }

    fn reset(&mut self) {
        *self = Debounce::new();
    }
}

/// True when a foreground window with these window-manager facts can be a
/// borderless/fullscreen app the user is actually running.
///
/// `iconic`: Win11 taskbar hover-preview foregrounds the hovered *minimized*
/// window with its restored DWM bounds for as long as the cursor stays on the
/// icon/thumbnail (verified 2026-07-26 against the live watcher) — a
/// minimized window is never a game in play.
/// `cloaked`: monitor-sized invisible shell windows (TextInputHost's
/// "Windows Input Experience" CoreWindow) take foreground during shell
/// interactions.
fn is_fullscreen_candidate(class: &str, exe: Option<&str>, iconic: bool, cloaked: bool) -> bool {
    !iconic
        && !cloaked
        && !matches!(class, "Progman" | "WorkerW" | "Shell_TrayWnd")
        && exe != Some("explorer.exe")
}

/// Executable file name (lowercase) of `pid`, or None.
fn process_exe_name(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; MAX_PATH as usize];
        let mut len = buf.len() as u32;
        let res = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(handle);
        res.ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        Some(path.rsplit(['\\', '/']).next()?.to_ascii_lowercase())
    }
}

/// Foreground borderless/fullscreen app for the suspend log.
struct FullscreenApp {
    exe: String,
    class: String,
    coverage: f64,
}

/// The foreground window when it is a borderless/fullscreen app (covers
/// ~a whole monitor) and is not the shell, a minimized window being
/// hover-previewed, a cloaked window, or nyxportal itself.
fn foreground_fullscreen_app(own_pid: u32, mons: &[Rect]) -> Option<FullscreenApp> {
    unsafe {
        let hwnd: HWND = GetForegroundWindow();
        if hwnd.is_invalid() {
            return None;
        }
        let mut class_buf = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut class_buf);
        let class = String::from_utf16_lossy(&class_buf[..n.max(0) as usize]);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == own_pid {
            return None;
        }
        let exe = process_exe_name(pid);
        let mut cloaked = 0u32;
        let cloaked = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut _ as *mut _,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0;
        if !is_fullscreen_candidate(&class, exe.as_deref(), IsIconic(hwnd).as_bool(), cloaked) {
            return None;
        }
        // DWM extended bounds exclude the invisible resize border that
        // GetWindowRect includes; fall back if DWM refuses.
        let mut r = RECT::default();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut _ as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_err()
            && GetWindowRect(hwnd, &mut r).is_err()
        {
            return None;
        }
        let win = Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top };
        if !covers_any(win, mons) {
            return None;
        }
        let coverage = mons.iter().map(|m| coverage(win, *m)).fold(0.0_f64, f64::max);
        Some(FullscreenApp { exe: exe.unwrap_or_default(), class, coverage })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::Rect;

    const MON: Rect = Rect { x: 0, y: 0, w: 3440, h: 1440 };

    #[test]
    fn full_cover_is_fullscreen() {
        assert!(covers_any(MON, &[MON]));
    }

    #[test]
    fn maximized_window_leaving_taskbar_row_is_not_fullscreen() {
        // Default 48 px taskbar -> ~96.7% coverage; must stay below threshold.
        let win = Rect { x: 0, y: 0, w: 3440, h: 1440 - 48 };
        assert!(!covers_any(win, &[MON]));
    }

    #[test]
    fn small_window_is_not_fullscreen() {
        let win = Rect { x: 100, y: 100, w: 1280, h: 720 };
        assert!(!covers_any(win, &[MON]));
    }

    #[test]
    fn oversized_borderless_still_counts() {
        // Some borderless games overhang the monitor by a few pixels.
        let win = Rect { x: -8, y: -8, w: 3456, h: 1456 };
        assert!(covers_any(win, &[MON]));
    }

    #[test]
    fn second_monitor_coverage_detected() {
        let mon2 = Rect { x: 3440, y: 0, w: 1920, h: 1080 };
        let win = Rect { x: 3440, y: 0, w: 1920, h: 1080 };
        assert!(covers_any(win, &[MON, mon2]));
    }

    #[test]
    fn zero_area_monitor_is_ignored() {
        let degenerate = Rect { x: 0, y: 0, w: 0, h: 0 };
        assert!(!covers_any(MON, &[degenerate]));
    }

    #[test]
    fn minimized_window_is_not_a_fullscreen_candidate() {
        // Win11 taskbar hover-preview foregrounds the hovered minimized
        // window with its restored (fullscreen) DWM bounds.
        assert!(!is_fullscreen_candidate("UnityWndClass", Some("game.exe"), true, false));
    }

    #[test]
    fn cloaked_window_is_not_a_fullscreen_candidate() {
        // e.g. TextInputHost's monitor-sized "Windows Input Experience"
        // CoreWindow, a common focus-fallback target.
        assert!(!is_fullscreen_candidate(
            "Windows.UI.Core.CoreWindow",
            Some("textinputhost.exe"),
            false,
            true
        ));
    }

    #[test]
    fn visible_foreground_game_is_a_candidate() {
        assert!(is_fullscreen_candidate("UnityWndClass", Some("game.exe"), false, false));
    }

    #[test]
    fn shell_windows_are_not_candidates() {
        assert!(!is_fullscreen_candidate("Progman", Some("explorer.exe"), false, false));
        assert!(!is_fullscreen_candidate("WorkerW", None, false, false));
        assert!(!is_fullscreen_candidate("Shell_TrayWnd", None, false, false));
        assert!(!is_fullscreen_candidate("XamlExplorerHostIslandWindow", Some("explorer.exe"), false, false));
    }

    #[test]
    fn debounce_suspends_after_two_busy_polls() {
        let mut d = Debounce::new();
        assert_eq!(d.tick(true), None);
        assert_eq!(d.tick(true), Some(Action::Suspend));
        assert_eq!(d.tick(true), None); // already suspended, no repeat
    }

    #[test]
    fn debounce_resumes_after_two_quiet_polls() {
        let mut d = Debounce::new();
        d.tick(true);
        d.tick(true);
        assert_eq!(d.tick(false), None); // loading-screen flap guard
        assert_eq!(d.tick(false), Some(Action::Resume));
        assert_eq!(d.tick(false), None);
    }

    #[test]
    fn debounce_flap_does_not_resume() {
        let mut d = Debounce::new();
        d.tick(true);
        d.tick(true);
        assert_eq!(d.tick(false), None);
        assert_eq!(d.tick(true), None); // busy again resets quiet count
        assert_eq!(d.tick(false), None);
        assert_eq!(d.tick(false), Some(Action::Resume));
    }

    #[test]
    fn debounce_never_resumes_if_never_suspended() {
        let mut d = Debounce::new();
        assert_eq!(d.tick(false), None);
        assert_eq!(d.tick(false), None);
    }
}

pub fn spawn_watcher(app: AppHandle) {
    std::thread::Builder::new()
        .name("activity-watcher".into())
        .spawn(move || {
            let own_pid = unsafe { GetCurrentProcessId() };
            let mut debounce = Debounce::new();
            let mut suspended_by_watcher = false;
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let state = app.state::<AppState>();
                if state.manual_pause.load(Ordering::Relaxed) {
                    // User paused manually; nothing for the watcher to do.
                    suspended_by_watcher = false;
                    debounce.reset();
                    continue;
                }
                if !state.config.lock().unwrap().pause_on_fullscreen {
                    // Flag turned off mid-suspend must not strand a paused
                    // wallpaper.
                    if suspended_by_watcher {
                        state.engine.lock().unwrap().resume_all();
                        suspended_by_watcher = false;
                    }
                    debounce.reset();
                    continue;
                }
                // QUNS_BUSY is deliberately NOT in this set: Windows raises
                // it while a taskbar hover-preview shows a fullscreen-sized
                // minimized window (verified 2026-07-26), so it cannot be
                // trusted on its own. Borderless fullscreen apps are caught
                // by the coverage check, exclusive fullscreen by
                // QUNS_RUNNING_D3D_FULL_SCREEN.
                let quns = unsafe { SHQueryUserNotificationState().ok() };
                let quns_busy = matches!(
                    quns,
                    Some(QUNS_RUNNING_D3D_FULL_SCREEN) | Some(QUNS_PRESENTATION_MODE)
                );
                let mons: Vec<Rect> =
                    crate::monitors::enumerate().iter().map(|m| m.rect).collect();
                let fullscreen_app = foreground_fullscreen_app(own_pid, &mons);
                let busy = quns_busy || fullscreen_app.is_some();
                match debounce.tick(busy) {
                    Some(Action::Suspend) => {
                        match &fullscreen_app {
                            Some(app) => tracing::info!(
                                exe = %app.exe,
                                class = %app.class,
                                coverage = app.coverage,
                                "borderless fullscreen app in foreground; suspending wallpaper"
                            ),
                            None => tracing::info!(
                                quns = quns.map(|q| q.0),
                                "fullscreen/presentation state; suspending wallpaper"
                            ),
                        }
                        state.engine.lock().unwrap().suspend_all();
                        suspended_by_watcher = true;
                    }
                    Some(Action::Resume) => {
                        tracing::info!("foreground app gone; resuming wallpaper");
                        state.engine.lock().unwrap().resume_all();
                        suspended_by_watcher = false;
                    }
                    None => {}
                }
            }
        })
        .expect("spawn activity watcher");
}
