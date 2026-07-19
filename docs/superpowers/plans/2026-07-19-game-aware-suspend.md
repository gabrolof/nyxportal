# Game-Aware Suspend Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Suspend wallpaper playback while borderless/fullscreen games run, and after 15 s fully release the Media Foundation engines (~280 MB + decoder objects), resuming at the saved position when the game closes.

**Architecture:** The 1 Hz activity watcher (`activity.rs`) gains a foreground-coverage check (foreground window covers ≥95% of a monitor's full bounds, shell processes excluded) OR'd with the existing `SHQueryUserNotificationState` check, behind a 2-busy/2-quiet debounce. The video render thread gains a third mode, `Parked`: after 15 one-second ticks in the suspended state it saves `GetCurrentTime()`, shuts down its `IMFMediaEngine`(s), and idles; `Resume` rebuilds them and seeks back. Pure logic (coverage math, debounce, park timer) is extracted into plain structs with unit tests; Win32/MF glue is manually verified, matching the project's existing pattern.

**Tech Stack:** Rust, `windows` crate (Win32 + Media Foundation), Tauri. Build/test via `pwsh scripts/build.ps1 -Cmd test` / `-Cmd clippy` / `-Cmd run`.

**Spec:** `docs/superpowers/specs/2026-07-19-game-aware-suspend-design.md`

## Global Constraints

- `clippy -D warnings` must stay clean; all commits leave `cargo test` green.
- No new config fields; the existing `pause_on_fullscreen` flag governs everything. Stage-2 delay is a code constant (15 s).
- Manual tray pause always wins; the watcher never resumes a user pause (existing behavior, must not regress).
- Webview renderer suspend/resume is unchanged.
- The wallpaper window and swapchain survive parking — the last presented frame must stay on screen (no black flash).

---

### Task 1: Detection pure logic — coverage ratio + debounce

**Files:**
- Modify: `src-tauri/src/activity.rs`

**Interfaces:**
- Consumes: `crate::monitors::Rect { x, y, w, h: i32 }`.
- Produces: `coverage(win: Rect, mon: Rect) -> f64`, `covers_any(win: Rect, mons: &[Rect]) -> bool`, `struct Debounce` with `fn tick(&mut self, busy: bool) -> Option<Action>` and `fn reset(&mut self)`, `enum Action { Suspend, Resume }`. Task 2 wires these into the watcher loop.

- [ ] **Step 1: Write the failing tests.** Append to `src-tauri/src/activity.rs`:

```rust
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
        // 48 px taskbar not covered -> 96.7% of height but window height
        // itself is only ~96.7% of monitor -> coverage < 0.95 is false here;
        // use a 72 px taskbar to land clearly below the threshold.
        let win = Rect { x: 0, y: 0, w: 3440, h: 1440 - 72 };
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
```

- [ ] **Step 2: Run tests to verify they fail.**

Run: `pwsh scripts/build.ps1 -Cmd test`
Expected: compile error — `covers_any`, `Debounce`, `Action` not found.

- [ ] **Step 3: Implement.** In `src-tauri/src/activity.rs`, below the imports, add:

```rust
use crate::monitors::Rect;

/// Fraction of `mon`'s area covered by `win` (0.0..=1.0).
pub(crate) fn coverage(win: Rect, mon: Rect) -> f64 {
    if mon.w <= 0 || mon.h <= 0 {
        return 0.0;
    }
    let ix = ((win.x + win.w).min(mon.x + mon.w) - win.x.max(mon.x)).max(0);
    let iy = ((win.y + win.h).min(mon.y + mon.h) - win.y.max(mon.y)).max(0);
    (ix as f64 * iy as f64) / (mon.w as f64 * mon.h as f64)
}

/// True when `win` covers ≥95% of any monitor's full bounds (incl. taskbar
/// area — that's what separates borderless/fullscreen from maximized).
pub(crate) fn covers_any(win: Rect, mons: &[Rect]) -> bool {
    mons.iter().any(|m| coverage(win, *m) >= 0.95)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Suspend,
    Resume,
}

/// 2-busy/2-quiet debounce so loading screens and window-style switches
/// don't flap the engine.
pub(crate) struct Debounce {
    busy_polls: u32,
    quiet_polls: u32,
    suspended: bool,
}

impl Debounce {
    pub(crate) fn new() -> Self {
        Debounce { busy_polls: 0, quiet_polls: 0, suspended: false }
    }

    pub(crate) fn tick(&mut self, busy: bool) -> Option<Action> {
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

    pub(crate) fn reset(&mut self) {
        *self = Debounce::new();
    }
}
```

- [ ] **Step 4: Run tests to verify they pass.**

Run: `pwsh scripts/build.ps1 -Cmd test`
Expected: all pass (13 existing + 10 new). Note: the watcher loop still uses its old inline counters — that changes in Task 2; `dead_code` warnings on the new items are acceptable *only* until Task 2, so if clippy complains, add `#[allow(dead_code)]` on `coverage`/`covers_any`/`Debounce` and remove it in Task 2.

- [ ] **Step 5: Commit.**

```bash
git add src-tauri/src/activity.rs
git commit -m "feat: coverage + debounce logic for game detection"
```

### Task 2: Foreground-coverage probe + watcher wiring

**Files:**
- Modify: `src-tauri/src/activity.rs` (the `spawn_watcher` loop, currently lines 17–57)

**Interfaces:**
- Consumes: Task 1's `covers_any`, `Debounce`, `Action`; `crate::monitors::enumerate() -> Vec<Monitor>` (`.rect: Rect`); `AppState { manual_pause: AtomicBool, config: Mutex<Config>, engine: Mutex<Engine> }` (as already used).
- Produces: nothing new for later tasks — this task completes detection end-to-end. `suspend_all`/`resume_all` calls are unchanged; Tasks 3–4 change what suspend *does* inside the video renderer.

- [ ] **Step 1: Add the Win32 probe.** In `src-tauri/src/activity.rs`, add imports and two functions:

```rust
use windows::core::BOOL;
use windows::Win32::Foundation::{CloseHandle, HWND, MAX_PATH, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId,
};
```

```rust
/// Executable file name (lowercase) of `pid`, or None.
fn process_exe_name(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, BOOL(0).into(), pid).ok()?;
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

/// True when the foreground window is a borderless/fullscreen app (covers
/// ≥95% of a monitor) and is not the shell or nyxportal itself.
fn foreground_covers_monitor(own_pid: u32, mons: &[crate::monitors::Rect]) -> bool {
    unsafe {
        let hwnd: HWND = GetForegroundWindow();
        if hwnd.is_invalid() {
            return false;
        }
        let mut class_buf = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut class_buf);
        if n > 0 {
            let class = String::from_utf16_lossy(&class_buf[..n as usize]);
            if matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd") {
                return false;
            }
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == own_pid {
            return false;
        }
        if process_exe_name(pid).as_deref() == Some("explorer.exe") {
            return false;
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
            return false;
        }
        let win = Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top };
        covers_any(win, mons)
    }
}
```

If the `windows` crate rejects `BOOL(0).into()` for `OpenProcess`'s `bInheritHandle`, pass `false.into()` — match whatever the crate version in `Cargo.toml` accepts; the rest of the crate has examples of both.

- [ ] **Step 2: Rewrite the watcher loop** to use `Debounce` + the new probe. Replace the body of `spawn_watcher`'s thread closure with:

```rust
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
        if suspended_by_watcher {
            state.engine.lock().unwrap().resume_all();
            suspended_by_watcher = false;
        }
        debounce.reset();
        continue;
    }
    let quns_busy = unsafe {
        matches!(
            SHQueryUserNotificationState(),
            Ok(QUNS_BUSY) | Ok(QUNS_RUNNING_D3D_FULL_SCREEN) | Ok(QUNS_PRESENTATION_MODE)
        )
    };
    let mons: Vec<Rect> = crate::monitors::enumerate().iter().map(|m| m.rect).collect();
    let busy = quns_busy || foreground_covers_monitor(own_pid, &mons);
    match debounce.tick(busy) {
        Some(Action::Suspend) => {
            tracing::info!("fullscreen/borderless app detected; suspending wallpaper");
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
```

Note the added `resume_all` when the user turns `pause_on_fullscreen` off mid-suspend — previously toggling the flag off while suspended left the wallpaper paused forever. Remove any `#[allow(dead_code)]` added in Task 1.

`monitors::enumerate()` once per second is a Win32 QueryDisplayConfig call — cheap, and it keeps hotplug correct with zero caching logic.

- [ ] **Step 3: Verify build + tests.**

Run: `pwsh scripts/build.ps1 -Cmd clippy` then `-Cmd test`
Expected: clippy clean, all tests pass.

- [ ] **Step 4: Manual verify detection.** With a video wallpaper active (`build.ps1 -Cmd run`):
- Open a game (or any app) in **borderless fullscreen** → within ~3 s the log shows "suspending wallpaper" and Task Manager shows nyxportal Video Decode at 0.
- Alt-tab back to desktop → within ~2 s "resuming wallpaper", playback continues.
- **Maximize** a normal window (taskbar visible) → no suspend.
- Fullscreen a YouTube video in the browser → suspends (this is by design: fullscreen video hides the desktop just like a game).

- [ ] **Step 5: Commit.**

```bash
git add src-tauri/src/activity.rs
git commit -m "feat: detect borderless games via foreground coverage"
```

### Task 3: Park timer state machine

**Files:**
- Create: `src-tauri/src/renderer/park.rs`
- Modify: `src-tauri/src/renderer/mod.rs` (add `pub mod park;` after `pub mod dx;`)

**Interfaces:**
- Consumes: nothing (pure).
- Produces: `struct ParkTimer` with `fn new() -> Self`, `fn on_suspend(&mut self) -> ParkAction`, `fn on_resume(&mut self) -> ParkAction`, `fn on_tick(&mut self) -> ParkAction`, `fn is_idle(&self) -> bool` (true in `Parked` — caller may block on recv), `fn is_suspended(&self) -> bool` (true in `Paused` or `Parked`); `enum ParkAction { None, Pause, Park, Play, Rebuild }`; `const PARK_AFTER_TICKS: u32 = 15`. Task 4 drives this from the video render thread at one tick per second.

- [ ] **Step 1: Write the failing tests.** Create `src-tauri/src/renderer/park.rs` with the tests first:

```rust
//! Pure state machine for two-stage suspend: Pause immediately, fully
//! release ("park") the media engines after PARK_AFTER_TICKS seconds.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suspend_pauses_immediately() {
        let mut t = ParkTimer::new();
        assert_eq!(t.on_suspend(), ParkAction::Pause);
        assert!(t.is_suspended());
        assert!(!t.is_idle());
    }

    #[test]
    fn parks_after_threshold_ticks() {
        let mut t = ParkTimer::new();
        t.on_suspend();
        for _ in 0..PARK_AFTER_TICKS - 1 {
            assert_eq!(t.on_tick(), ParkAction::None);
        }
        assert_eq!(t.on_tick(), ParkAction::Park);
        assert!(t.is_idle());
    }

    #[test]
    fn resume_before_threshold_just_plays() {
        let mut t = ParkTimer::new();
        t.on_suspend();
        t.on_tick();
        assert_eq!(t.on_resume(), ParkAction::Play);
        assert!(!t.is_suspended());
        // counter restarts on the next suspend
        t.on_suspend();
        for _ in 0..PARK_AFTER_TICKS - 1 {
            assert_eq!(t.on_tick(), ParkAction::None);
        }
        assert_eq!(t.on_tick(), ParkAction::Park);
    }

    #[test]
    fn resume_after_park_rebuilds() {
        let mut t = ParkTimer::new();
        t.on_suspend();
        for _ in 0..PARK_AFTER_TICKS {
            t.on_tick();
        }
        assert_eq!(t.on_resume(), ParkAction::Rebuild);
        assert!(!t.is_suspended());
    }

    #[test]
    fn ticks_while_active_do_nothing() {
        let mut t = ParkTimer::new();
        assert_eq!(t.on_tick(), ParkAction::None);
        assert!(!t.is_suspended());
    }

    #[test]
    fn double_suspend_does_not_restart_counter() {
        let mut t = ParkTimer::new();
        t.on_suspend();
        for _ in 0..PARK_AFTER_TICKS - 1 {
            t.on_tick();
        }
        assert_eq!(t.on_suspend(), ParkAction::None); // idempotent
        assert_eq!(t.on_tick(), ParkAction::Park);
    }

    #[test]
    fn parked_stays_parked_on_further_input() {
        let mut t = ParkTimer::new();
        t.on_suspend();
        for _ in 0..PARK_AFTER_TICKS {
            t.on_tick();
        }
        assert_eq!(t.on_suspend(), ParkAction::None);
        assert_eq!(t.on_tick(), ParkAction::None);
        assert!(t.is_idle());
    }
}
```

- [ ] **Step 2: Run tests to verify they fail.**

Run: `pwsh scripts/build.ps1 -Cmd test`
Expected: compile error — `ParkTimer` not defined. (Remember the `pub mod park;` line in `renderer/mod.rs` or the file won't compile at all.)

- [ ] **Step 3: Implement** in the same file, above the tests:

```rust
pub const PARK_AFTER_TICKS: u32 = 15;

#[derive(Debug, PartialEq, Eq)]
pub enum ParkAction {
    None,
    /// Stage 1: IMFMediaEngine::Pause().
    Pause,
    /// Stage 2: save position, shut the engines down.
    Park,
    /// Resume from stage 1: Play().
    Play,
    /// Resume from stage 2: rebuild engines, seek, play.
    Rebuild,
}

#[derive(Debug, PartialEq, Eq)]
enum Phase {
    Active,
    Paused { ticks: u32 },
    Parked,
}

pub struct ParkTimer {
    phase: Phase,
}

impl ParkTimer {
    pub fn new() -> Self {
        ParkTimer { phase: Phase::Active }
    }

    pub fn on_suspend(&mut self) -> ParkAction {
        match self.phase {
            Phase::Active => {
                self.phase = Phase::Paused { ticks: 0 };
                ParkAction::Pause
            }
            _ => ParkAction::None,
        }
    }

    pub fn on_resume(&mut self) -> ParkAction {
        let action = match self.phase {
            Phase::Paused { .. } => ParkAction::Play,
            Phase::Parked => ParkAction::Rebuild,
            Phase::Active => ParkAction::None,
        };
        self.phase = Phase::Active;
        action
    }

    pub fn on_tick(&mut self) -> ParkAction {
        match &mut self.phase {
            Phase::Paused { ticks } => {
                *ticks += 1;
                if *ticks >= PARK_AFTER_TICKS {
                    self.phase = Phase::Parked;
                    ParkAction::Park
                } else {
                    ParkAction::None
                }
            }
            _ => ParkAction::None,
        }
    }

    pub fn is_idle(&self) -> bool {
        self.phase == Phase::Parked
    }

    pub fn is_suspended(&self) -> bool {
        !matches!(self.phase, Phase::Active)
    }
}

impl Default for ParkTimer {
    fn default() -> Self {
        Self::new()
    }
}
```

- [ ] **Step 4: Run tests to verify they pass.**

Run: `pwsh scripts/build.ps1 -Cmd test`
Expected: all pass. Clippy may flag the not-yet-used module — `#[allow(dead_code)]` on the struct is acceptable only until Task 4 wires it in.

- [ ] **Step 5: Commit.**

```bash
git add src-tauri/src/renderer/park.rs src-tauri/src/renderer/mod.rs
git commit -m "feat: park timer state machine for two-stage suspend"
```

### Task 4: Park/rebuild in the video render thread

**Files:**
- Modify: `src-tauri/src/renderer/video.rs`

**Interfaces:**
- Consumes: Task 3's `ParkTimer`/`ParkAction` (`use super::park::{ParkAction, ParkTimer};`); existing `create_engine`, `FadeState`, `dx::Quad`, `crate::notify`.
- Produces: no external interface change — `VideoRenderer::suspend()/resume()` keep sending `Cmd::Suspend`/`Cmd::Resume`; everything below happens inside the render thread.

- [ ] **Step 1: Lift `Mode` and engine construction out of `render_thread`.** Move the `enum Mode` (currently declared inside `render_thread`, `video.rs:161-164`) to module scope, add a `Parked` variant, and factor the mode-construction half of the `setup` closure (`video.rs:169-186`) into a function:

```rust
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
```

The `setup` closure shrinks to: `MFStartup`, `dx::create_device()`, `dx::create_swapchain(...)`, then `build_mode(&gpu, &app, &url, &crossfade)`.

- [ ] **Step 2: Add park/rebuild helpers** (module scope, below `build_mode`):

```rust
/// Save the active engine's clock and shut everything down. The swapchain
/// keeps presenting nothing — the last frame stays on the wallpaper window.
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
            // stay Parked; next Resume retries
        }
    }
}
```

`SetCurrentTime` before the media source finishes loading queues the seek inside Media Foundation; if the engine rejects it the error is ignored and playback starts at 0.

- [ ] **Step 3: Rewire the command loop.** Replace the `suspended: bool` local (`video.rs:203`) with `let mut park = ParkTimer::new();`, and replace the `cmd` receive block + `Suspend`/`Resume` arms + the `if suspended { continue; }` (`video.rs:205-267`) with:

```rust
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
```

Two subtleties:
- The old code's `None => {}` arm becomes the tick driver. While rendering normally (4 ms timeout) `on_tick` fires constantly but is a no-op in `Active` — see Task 3's `ticks_while_active_do_nothing` test.
- `render_thread`'s `crossfade` parameter is consumed by the old setup closure via move. Change the closure to borrow (`build_mode(&gpu, &app, &url, &crossfade)`) so `crossfade` and `url` stay available for `unpark_mode`.

The render `match &mut mode` at `video.rs:268` gains an empty arm: `Mode::Parked { .. } => {}` (unreachable in practice — parked implies suspended implies `continue` — but the match must be exhaustive). The shutdown block after `'outer` (`video.rs:390-401`) also gains `Mode::Parked { .. } => {}`.

- [ ] **Step 4: Build, clippy, tests.**

Run: `pwsh scripts/build.ps1 -Cmd clippy` then `-Cmd test`
Expected: clean, all pass.

- [ ] **Step 5: Manual verify the full two-stage cycle** (`build.ps1 -Cmd run`, video wallpaper, release build numbers in Task Manager):
- Borderless game/app up → wallpaper pauses ≤ 3 s (log line), last frame frozen on desktop behind it.
- Stay in-game 15 s → log "video parked"; nyxportal working set drops by roughly the frame-pool size (~280 MB for 4K); GPU Video Decode stays 0.
- Quick alt-tab out before 15 s → instant resume (stage 1 path).
- After a long session, close the game → log "engines rebuilt; resuming at N s"; playback continues near the saved position; desktop never flashes black.
- Repeat the cycle twice more (park → rebuild → park) to shake out leaks: working set should return to the same level each time.
- Crossfade enabled: same cycle; verify the loop still crossfades after a rebuild.
- Tray manual pause during a parked state, then untoggle `pause_on_fullscreen`: no crash, wallpaper resumes.

- [ ] **Step 6: Commit.**

```bash
git add src-tauri/src/renderer/video.rs
git commit -m "feat: two-stage suspend parks media engines after 15s"
```

### Task 5: UI label, docs, full verification

**Files:**
- Modify: `ui/settings.html:50`, `README.md`, `docs/verification-2026-07.md`

**Interfaces:** none — copy and docs only.

- [ ] **Step 1: Update the toggle label.** In `ui/settings.html:50`:

```html
<label class="tgl"><input type="checkbox" id="t-pause" /><i></i>Pause while games or fullscreen apps run</label>
```

(`id="t-pause"` and the `pause_on_fullscreen` config key stay — no JS or Rust changes.)

- [ ] **Step 2: Update README.** In the features list, replace the pause-on-fullscreen bullet with:

```markdown
- Auto-pause while games or fullscreen apps run (detects borderless windowed
  games, not just exclusive fullscreen); after 15 s the video decoder is fully
  released (~hundreds of MB freed) and playback resumes at the same position
  when the game closes.
```

Also add to Known limitations:

```markdown
- Games played in a small (non-fullscreen) window are not detected by
  auto-pause; use the tray Pause if needed.
```

- [ ] **Step 3: Append verification rows** to `docs/verification-2026-07.md` (fill in the measured numbers from Task 4 Step 5, dated 2026-07-19):

```markdown
## Game-aware suspend — 2026-07-19

| Check | Result | Evidence |
|---|---|---|
| Borderless app → suspend ≤ 3 s | | |
| Maximized window does NOT suspend | | |
| Park after 15 s frees frame pools | | working set before/after |
| Quick alt-tab resume is instant (stage 1) | | |
| Rebuild resumes at saved position | | |
| Repeated park/rebuild cycles leak-free | | |
| Crossfade still works after rebuild | | |
| clippy -D warnings / cargo test | | |
```

- [ ] **Step 4: Final gate.**

Run: `pwsh scripts/build.ps1 -Cmd clippy` && `pwsh scripts/build.ps1 -Cmd test`
Expected: clean / all green (13 existing + 17 new).

- [ ] **Step 5: Commit.**

```bash
git add ui/settings.html README.md docs/verification-2026-07.md
git commit -m "feat: game-aware suspend — ui label, docs, verification"
```

---

## Self-review notes

- Spec coverage: detection heuristic + exclusions + debounce (T1/T2), all-monitors suspend (existing `suspend_all`, unchanged), two-stage park (T3/T4), position restore + crossfade rebuild + failure path (T4), config-flag semantics + UI label (T5), tests-vs-manual split per spec §3 (T1/T3 pure, T2/T4 manual).
- Declined scope (GPU-load detection, safe mode, device-lost) not present anywhere.
- Type consistency: `ParkAction` names match between T3 definition and T4 usage; `covers_any`/`Debounce` match between T1 and T2; `build_mode`/`park_mode`/`unpark_mode` all defined in T4.
- Win32 API note: exact `BOOL` conversion idioms vary by `windows` crate version — T2 flags the one spot where the implementer may need `false.into()`.
