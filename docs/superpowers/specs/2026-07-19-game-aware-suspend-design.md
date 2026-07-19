# Game-aware suspend with two-stage deep release — design

**Date:** 2026-07-19
**Motivation:** On 2026-07-18 the machine bluescreened (bugcheck 0x13A,
KERNEL_MODE_HEAP_CORRUPTION) while gaming with nyxportal active. The current
activity watcher only detects *exclusive* fullscreen via
`SHQueryUserNotificationState`, so borderless-windowed games never trigger
suspend and 4K NVDEC decode keeps running during play. Suspend today is
`IMFMediaEngine::Pause()` only — the decoder and ~280 MB of decoded-frame
pools stay resident for the whole session.

nyxportal cannot prevent a kernel-mode driver crash; the goal is to minimize
its GPU/driver footprint while games run and keep behavior graceful.

## Scope

In: game detection via foreground-coverage heuristic; two-stage suspend
(pause → full media-engine teardown); position-preserving resume.
Out (explicitly declined for now): GPU-load-threshold detection, safe-mode
after unclean shutdown, DXGI device-lost recovery.

## 1. Detection — `activity.rs`

Keep the existing 1 Hz watcher and its `SHQueryUserNotificationState` check.
Add a foreground-coverage check, OR'd in as "busy":

- `GetForegroundWindow()` → window rect via `DwmGetWindowAttribute`
  (`DWMWA_EXTENDED_FRAME_BOUNDS`, falling back to `GetWindowRect`).
- Busy if the rect covers ≥ 99% of any monitor's **full bounds** (not the
  work area — covering the taskbar zone is what distinguishes
  borderless/fullscreen from merely maximized).
  *(Amended during implementation: originally 95%, but a maximized window
  minus a 48 px taskbar already covers ~96.7%, so 95% cannot separate the
  two; borderless games cover essentially 100%. Caught by unit test.)*
- Excluded processes: `explorer.exe`, nyxportal's own windows (incl.
  wallpaper hosts / WorkerW chain), and windows whose class is the desktop
  shell (`Progman`, `WorkerW`).
- Debounce: 2 consecutive busy polls → suspend; 2 consecutive quiet polls →
  resume (avoids flapping during loading screens / style switches).
- Manual tray pause always wins; the watcher never resumes a user pause.
- Any busy trigger suspends **all** monitors' wallpapers.

Config: the existing `pause_on_fullscreen` flag governs the whole behavior.
Its meaning widens to "pause while a game or fullscreen app is running";
settings UI label updated. No new toggles. Stage-2 delay is a code constant.

## 2. Two-stage suspend — `engine.rs`, `renderer/video.rs`

- **Stage 1 (immediate):** `Pause()` as today. Short alt-tabs stay instant.
- **Stage 2 (after 15 s continuously suspended):** the video render thread
  saves `GetCurrentTime()` per engine, then releases the `IMFMediaEngine`(s)
  and their frame pools. The wallpaper window and swapchain remain; the last
  presented frame stays on screen (no black flash behind the game).
  The render loop idles (no present) while parked.
- **Resume from stage 1:** `Play()` as today.
- **Resume from stage 2:** rebuild the engine(s) from the stored source,
  `SetCurrentTime(saved)`, play. Crossfade mode rebuilds its FadeSet; the
  active engine seeks to the saved position, the standby parks as normal.
- **Failure path:** a rebuild failure routes into the existing video-error
  path (toast + tracing log + renderer teardown); the app keeps running.

The 15 s timer lives in the render thread (it already wakes on a
recv-timeout tick), keyed off the time the Suspend command arrived; a Resume
before the deadline cancels stage 2.

Webview renderer suspend/resume is unchanged.

## 3. Testing

- Unit tests (pure logic, fake inputs): coverage ratio math, busy/quiet
  debounce transitions, the stage-1→stage-2→resume state machine (extracted
  as a plain struct so it is testable without Win32/MF).
- Manual verification: borderless game → suspend ≤ 3 s; working set drops
  ~280 MB after 15 s suspended; quick alt-tab out/in → instant resume;
  resume after long session restores position; CPU ~0% and no Video Decode
  engine activity while gaming; taskbar/maximized apps do NOT trigger
  suspend.

## Caveat recorded for the user

0x13A is kernel heap corruption by a driver (or unstable RAM/OC). This
feature lowers nyxportal's contribution to driver load; it cannot guarantee
the BSOD never recurs. If it does recur with the wallpaper suspended,
investigate GPU driver version and memory/OC stability.
