# nyxportal Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Rust/Tauri v2 Windows tray app that renders local HTML, URLs, or hardware-decoded looping video (with crossfade) as the live desktop wallpaper behind the icons.

**Architecture:** One Tauri v2 process. Raw (webview-less) Tauri windows are reparented into the Windows WorkerW wallpaper layer; each is driven by a `Renderer` — either a WebView2 webview (HTML/URL) or a Media Foundation `IMFMediaEngine` → D3D11 swapchain (video, NVDEC decode, dual-engine shader crossfade). Core Rust modules: wallpaper-layer attach, monitor manager, activity watcher, config, tray. Settings UI is a local-HTML Tauri window.

**Tech Stack:** Rust (MSVC target on Windows host, driven from WSL via `powershell.exe`), Tauri v2 (+ plugins: single-instance, autostart, dialog, notification), `windows` crate (Win32/D3D11/DXGI/MF), serde/serde_json, vanilla HTML/JS settings UI.

## Global Constraints

- Target machine: Windows 11 build 26200, RTX 3080. WebView2 runtime preinstalled (ships with Win11).
- The repo lives in WSL. All builds run Windows-side via `powershell.exe`; Windows accesses the checkout through its `\\wsl.localhost\<Distro>\...` UNC path. `CARGO_TARGET_DIR` must point at a Windows path (`$env:LOCALAPPDATA\nyxportal-target`) — never build target dirs into the WSL filesystem.
- All `powershell.exe` invocations from WSL use `-NoProfile`. Helper: `scripts/build.ps1` (Task 1) is the single entry point for build/test/run.
- Config path: `%APPDATA%\nyxportal\config.json`. Logs: `%APPDATA%\nyxportal\logs\`.
- Videos always play muted. Crossfade default 2.0 s, configurable.
- Per-monitor-DPI-aware-v2 manifest.
- Every commit message uses conventional prefix (`feat:`, `fix:`, `test:`, `chore:`) and ends with the Claude Code co-author trailer.
- Windows-only code paths: unit tests that need Win32 run behind `#[cfg(windows)]`; pure-logic tests (config, layout math) must not require Win32 and run in plain `cargo test`.

---

### Task 1: Windows toolchain bootstrap + repo scaffold

**Files:**
- Create: `scripts/build.ps1`, `.gitignore`, `README.md`
- Create (generated): `src-tauri/` via `cargo`/`tauri` scaffold in later task; this task only proves plain Rust builds.
- Create: `hello/src/main.rs`, `hello/Cargo.toml` (throwaway proof crate, deleted at end of task)

**Interfaces:**
- Produces: working `wsl→powershell.exe` build pipeline; command convention `pwsh-build <subcommand>` used by all later tasks: from WSL run `powershell.exe -NoProfile -File scripts/build.ps1 -Cmd <build|test|run|clippy>`.

- [ ] **Step 1: Install toolchain on Windows host (idempotent)**

```bash
powershell.exe -NoProfile -Command "winget install --id Rustlang.Rustup -e --accept-package-agreements --accept-source-agreements; winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override '--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended'"
```
Expected: both report installed (or already installed). Then `powershell.exe -NoProfile -Command "rustup default stable-msvc; rustc --version"` prints a stable version. If `rustup` is not on PATH in the same shell, retry in a fresh `powershell.exe` call (PATH refresh).

- [ ] **Step 2: Write `scripts/build.ps1`**

```powershell
param([Parameter(Mandatory)][string]$Cmd, [string]$CrateDir = "src-tauri")
$ErrorActionPreference = "Stop"
$env:CARGO_TARGET_DIR = "$env:LOCALAPPDATA\nyxportal-target"
$repo = Split-Path $PSScriptRoot -Parent
Set-Location (Join-Path $repo $CrateDir)
switch ($Cmd) {
  "build"  { cargo build }
  "test"   { cargo test }
  "clippy" { cargo clippy -- -D warnings }
  "run"    { cargo run }
  default  { throw "unknown cmd $Cmd" }
}
exit $LASTEXITCODE
```

- [ ] **Step 3: Prove the pipeline with a throwaway crate**

```bash
cd /path/to/nyxportal && cargo_new() { powershell.exe -NoProfile -Command "Set-Location '\\\\wsl.localhost\\<Distro>\\path\\to\\nyxportal'; cargo new hello"; }; cargo_new
powershell.exe -NoProfile -File scripts/build.ps1 -Cmd run -CrateDir hello
```
Expected: `Hello, world!`. If `Set-Location` on the UNC path fails or the build is unusably slow (>2 min for hello-world), fall back: add a robocopy mirror step to `build.ps1` (mirror repo → `$env:LOCALAPPDATA\nyxportal-src`, build there) and re-verify before continuing.

- [ ] **Step 4: `.gitignore` + README stub, delete `hello/`, commit**

`.gitignore`: `target/`, `node_modules/`, `*.log`. README: one paragraph (what nyxportal is, `build.ps1` usage).

```bash
git add -A && git commit -m "chore: toolchain bootstrap + build pipeline"
```

### Task 2: Tauri v2 scaffold — tray, single instance, empty settings window

**Files:**
- Create: `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`, `src-tauri/src/main.rs`, `src-tauri/src/lib.rs`, `src-tauri/build.rs`, `src-tauri/icons/*` (generated), `ui/settings.html`
- Test: manual run

**Interfaces:**
- Produces: `run_app()` in `lib.rs` — Tauri builder with tray (`Open settings`, `Pause`, `Quit`), single-instance plugin, and a hidden-by-default `settings` window loading `ui/settings.html`. Tray IDs: `"open-settings"`, `"pause"`, `"quit"`. `AppState` struct (empty for now) in `lib.rs`, managed via `app.manage()`.

- [ ] **Step 1: Scaffold.** `src-tauri/Cargo.toml` deps: `tauri = { version = "2", features = ["tray-icon"] }`, `tauri-plugin-single-instance = "2"`, `tauri-plugin-dialog = "2"`, `tauri-plugin-autostart = "2"`, `tauri-plugin-notification = "2"`, `serde`, `serde_json`, `windows` (features added per-task later). `tauri.conf.json`: app name `nyxportal`, identifier `com.gabriel.nyxportal`, `"windows": [{ "label": "settings", "url": "settings.html", "visible": false, "width": 860, "height": 620, "title": "nyxportal" }]`, frontendDist `../ui`.
- [ ] **Step 2: `lib.rs` run_app(): build tray with the three items; `open-settings` shows+focuses the settings window; `quit` exits; `pause` is a stub toggling its own text Pause/Resume. Single-instance callback shows settings window. Closing settings window hides it instead of exiting (`WindowEvent::CloseRequested` → `prevent_close` + hide`).`ui/settings.html`: placeholder page with dark background and "nyxportal" heading.
- [ ] **Step 3: Run + verify manually** via `build.ps1 -Cmd run`: tray icon appears, menu works, second launch focuses settings instead of starting, Quit exits cleanly.
- [ ] **Step 4: Commit** `feat: tauri scaffold with tray and single instance`

### Task 3: Config module (TDD)

**Files:**
- Create: `src-tauri/src/config.rs`
- Modify: `src-tauri/src/lib.rs` (add `mod config;`, load at startup into `AppState`)

**Interfaces:**
- Produces:
```rust
pub enum SourceKind { Html, Url, Video }
pub struct Source { pub kind: SourceKind, pub path_or_url: String }
pub enum Mode { Mirror, Span, Custom }
pub struct Crossfade { pub enabled: bool, pub seconds: f32 }   // default {false, 2.0}
pub struct Config {
  pub schema_version: u32,                      // 1
  pub mode: Mode,                               // default Mirror
  pub source: Option<Source>,
  pub custom_assignments: BTreeMap<String, Source>, // key = monitor device path
  pub crossfade: Crossfade,
  pub run_on_startup: bool, pub start_minimized: bool, pub pause_on_fullscreen: bool, // default true
  pub recent: Vec<Source>,                      // max 8, most-recent-first, deduped
}
impl Config {
  pub fn load(path: &Path) -> Config;   // missing → defaults; corrupt → rename to .bad, defaults
  pub fn save(&self, path: &Path) -> std::io::Result<()>;  // atomic: write .tmp then rename
  pub fn push_recent(&mut self, s: Source);
}
pub fn config_path() -> PathBuf;  // %APPDATA%\nyxportal\config.json
```

- [ ] **Step 1: Write failing tests** in `config.rs` `#[cfg(test)]`: round-trip save/load equality; missing file → defaults; corrupt JSON → defaults AND `.bad` file exists; `push_recent` dedupes and caps at 8. Use `tempfile`-free approach: `std::env::temp_dir().join(unique)` .
- [ ] **Step 2: Run** `build.ps1 -Cmd test` → FAIL (module empty).
- [ ] **Step 3: Implement** with serde derive, `#[serde(default)]` on every field for forward compat.
- [ ] **Step 4: Run tests** → PASS. **Step 5: Commit** `feat: config load/save with corruption recovery`

### Task 4: Monitor manager — enumeration + layout math (TDD for math)

**Files:**
- Create: `src-tauri/src/monitors.rs`
- Modify: `src-tauri/src/lib.rs` (`mod monitors;`)

**Interfaces:**
- Produces:
```rust
pub struct Monitor { pub id: String /*device path*/, pub rect: Rect /*virtual-screen px*/, pub is_primary: bool }
pub struct Rect { pub x: i32, pub y: i32, pub w: i32, pub h: i32 }
pub fn enumerate() -> Vec<Monitor>;                      // Win32: EnumDisplayMonitors + QueryDisplayConfig for stable device path IDs
pub fn span_rect(mons: &[Monitor]) -> Rect;              // bounding box of all rects
pub fn plan_windows(cfg: &Config, mons: &[Monitor]) -> Vec<WindowPlan>;
pub struct WindowPlan { pub rect: Rect, pub source: Source, pub monitor_id: Option<String> } // None = span window
```
`plan_windows` rules: Mirror → one plan per monitor, same source (skip if `cfg.source` is None). Span → single plan covering `span_rect`. Custom → one plan per monitor that has an assignment; unassigned monitors get no window; if an assignment references an absent monitor id it is ignored (kept in config).

- [ ] **Step 1: Failing tests** (pure, no Win32): `span_rect` over monitors at `(0,0,2560,1440)` and `(2560,-200,1920,1080)` → `(0,-200,4480,1640)`; `plan_windows` for each mode incl. unassigned-monitor and absent-id cases.
- [ ] **Step 2: Run → FAIL. Step 3: implement math. Step 4: tests PASS.**
- [ ] **Step 5: Implement `enumerate()`** (`windows` crate features: `Win32_Graphics_Gdi`, `Win32_Devices_Display`). Add a temporary debug print of monitors on app start; run and verify real monitor list matches reality. Remove print.
- [ ] **Step 6: Commit** `feat: monitor enumeration and layout planning`

### Task 5: WorkerW attach — the wallpaper layer

**Files:**
- Create: `src-tauri/src/wallpaper_layer.rs`
- Modify: `src-tauri/src/lib.rs`

**Interfaces:**
- Produces:
```rust
/// Attach hwnd behind desktop icons. Returns the host HWND it was parented under.
pub fn attach(hwnd: HWND) -> anyhow::Result<HWND>;
pub fn detach(hwnd: HWND);                       // reparent to null, used on teardown
pub fn host_alive(host: HWND) -> bool;           // IsWindow — liveness poll uses this
```
Attach algorithm (in order, first success wins; each verified by `IsWindow(parent)` after `SetParent`):
1. `FindWindowW("Progman")` → `SendMessageTimeoutW(progman, 0x052C, 0xD, 0x1, SMTO_NORMAL, 1000)`.
2. **Modern (Win11 24H2+):** `FindWindowExW(progman, 0, "WorkerW", null)` → `SetParent(hwnd, that)`.
3. **Classic:** `EnumWindows`; for the top-level window owning a `SHELLDLL_DefView` child, take `FindWindowExW(null, that_window, "WorkerW", null)` → `SetParent(hwnd, it)`.
4. **Fallback:** `SetParent(hwnd, progman)` + `SetWindowPos(hwnd, HWND_BOTTOM, …)`.
Window style before attach: `WS_POPUP`, no activate, no taskbar (`WS_EX_NOACTIVATE|WS_EX_TOOLWINDOW`), positioned via WindowPlan rect translated into host client coords (`MapWindowPoints` from virtual screen).

- [ ] **Step 1: Solid-color proof.** Create one webview-less Tauri window (`tauri::window::WindowBuilder`) with a red background (paint via `WM_ERASEBKGND` default brush is fine: set class background by just using a webview with `<body style="background:red">` if raw paint is friction — simplest allowed), sized to primary monitor, attach it.
- [ ] **Step 2: Manual verify:** desktop shows red behind icons; icons clickable; apps layer above; `Win+D` doesn't kill it. Take a screenshot for the record via `powershell.exe` if convenient.
- [ ] **Step 3: Liveness loop:** spawn a thread polling `host_alive` every 2 s; on death (kill explorer.exe in Task Manager → it restarts) re-run attach for all wallpaper windows. Manual verify: `taskkill /f /im explorer.exe; start explorer` → red wallpaper returns within ~4 s.
- [ ] **Step 4: Commit** `feat: WorkerW attach with 24H2 + classic + progman fallbacks`

### Task 6: WebViewRenderer — HTML/URL wallpapers

**Files:**
- Create: `src-tauri/src/renderer/mod.rs`, `src-tauri/src/renderer/webview.rs`
- Modify: `src-tauri/src/lib.rs`

**Interfaces:**
- Produces:
```rust
pub trait Renderer {
  fn suspend(&mut self);   // → ~0 CPU/GPU
  fn resume(&mut self);
  fn resize(&mut self, rect: Rect);
  fn destroy(self: Box<Self>);
}
pub struct WebViewRenderer { … }
impl WebViewRenderer { pub fn new(app: &AppHandle, window_label: &str, source: &Source, rect: Rect) -> anyhow::Result<Self> }
```
- Local HTML: register custom protocol `wp://` in Tauri serving files rooted at the HTML file's parent dir (`register_uri_scheme_protocol`), navigate to `wp://localhost/<filename>`. URL sources navigate directly.
- Suspend: `webview.hide()` then `ICoreWebView2_3::TrySuspend` via `webview2-com` interop obtained from wry's `with_webview` accessor (Tauri exposes `WebviewWindow::with_webview` → controller). Resume: `Resume` + show.
- Autoplay: launch arg `--autoplay-policy=no-user-gesture-required` via `additional_browser_args` so HTML wallpapers with media auto-run.

- [ ] **Step 1: Implement + wire:** on app start (temp harness in `lib.rs`): build WindowPlans from config; for the primary monitor create wallpaper window, attach (Task 5), then `WebViewRenderer::new` with a local animated HTML page configured in a temp config file by hand.
- [ ] **Step 2: Manual verify:** the local page animates behind icons at full resolution; relative image assets load; a `https://` URL also works.
- [ ] **Step 3: Verify suspend:** temporary tray item calls suspend/resume; Task Manager: nyxportal + WebView2 processes drop to ~0% CPU when suspended.
- [ ] **Step 4: Commit** `feat: webview renderer for html/url wallpapers`

### Task 7: NativeVideoRenderer — MF MediaEngine → D3D11, gapless loop

**Files:**
- Create: `src-tauri/src/renderer/video.rs`, `src-tauri/src/renderer/dx.rs`
- Modify: `src-tauri/src/renderer/mod.rs`

**Interfaces:**
- Produces:
```rust
pub struct VideoRenderer { … }
impl VideoRenderer { pub fn new(hwnd: HWND, path: &Path, rect: Rect, crossfade: Crossfade) -> anyhow::Result<Self> }
impl Renderer for VideoRenderer { … }
```
`dx.rs`: `create_device() -> (ID3D11Device, ID3D11DeviceContext, IMFDXGIDeviceManager)` — `D3D11CreateDevice` with `D3D11_CREATE_DEVICE_BGRA_SUPPORT|VIDEO_SUPPORT`, multithread-protected, `MFCreateDXGIDeviceManager` + `ResetDevice`. `create_swapchain(hwnd, w, h)` — `CreateSwapChainForHwnd`, `DXGI_SWAP_EFFECT_FLIP_DISCARD`, 2 buffers, `DXGI_FORMAT_B8G8R8A8_UNORM`.

`video.rs` core (windows crate features add: `Win32_Media_MediaFoundation`, `Win32_Graphics_Direct3D11`, `Win32_Graphics_Dxgi`, `Win32_System_Com`):
```rust
// setup: MFStartup(MF_VERSION); attributes: MF_MEDIA_ENGINE_DXGI_MANAGER=dxgi_mgr,
// MF_MEDIA_ENGINE_CALLBACK=notify_impl, MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT=DXGI_FORMAT_B8G8R8A8_UNORM;
// IMFMediaEngineClassFactory::CreateInstance(0, attrs) -> IMFMediaEngine
// engine.SetMuted(true); engine.SetLoop(true); engine.SetSource(BSTR of file URL); engine.Load();
// render thread @ vsync: if engine.OnVideoStreamTick(&mut pts).is_ok_and(|new| new) {
//     engine.TransferVideoFrame(&backbuffer, None, &dst_rect, None); swapchain.Present(1, 0);
// } else { std::thread::sleep(4ms) }   // no new frame → no GPU work
```
Suspend = `engine.Pause()` + stop render thread (park via `AtomicBool` + condvar). Resume = `Play()` + unpark. Destroy = `Shutdown()` + `MFShutdown` refcount.
Scaling: `dst_rect` implements cover semantics (fill window, crop overflow) computed from `IMFMediaEngine::GetNativeVideoSize`.

- [ ] **Step 1: Get a test video.** `powershell.exe` download of a known 4K sample (or any local mp4 the user has; else generate 10 s test clip after installing ffmpeg via winget: `winget install Gyan.FFmpeg`, then `ffmpeg -f lavfi -i testsrc2=size=3840x2160:rate=24 -t 10 -c:v libx264 sample4k.mp4` into `%APPDATA%\nyxportal\`).
- [ ] **Step 2: Implement `dx.rs` + `video.rs` (no crossfade yet), run `--windowed`:** add CLI flag in `main.rs` — `nyxportal --windowed <file>` opens a normal 1280×720 window with VideoRenderer instead of wallpaper mode. Verify: video plays, loops without visible gap, muted.
- [ ] **Step 3: Perf check:** Task Manager while 4K24 plays windowed: nyxportal CPU ≤ ~3%, GPU "Video Decode" engine active (proof of NVDEC). Record numbers in commit message.
- [ ] **Step 4: Attach as wallpaper** (temp harness: config with video source) → verify behind icons.
- [ ] **Step 5: Commit** `feat: native MF video renderer with gapless loop`

### Task 8: Crossfade — dual engine + shader blend

**Files:**
- Modify: `src-tauri/src/renderer/video.rs`, `src-tauri/src/renderer/dx.rs`
- Create: `src-tauri/src/renderer/blend.hlsl` (embedded via `include_str!`, compiled at runtime with `D3DCompile`)

**Interfaces:**
- Consumes: `VideoRenderer` internals from Task 7. Behavior addition only; public API unchanged (crossfade config already passed in `new`).

Design: when `crossfade.enabled`, run two `IMFMediaEngine` instances A/B on the same file, each `SetLoop(false)`. Each engine gets its own `TransferVideoFrame` target texture (BGRA, video native size). State machine on the render thread:
- `Solo(active)`: transfer active's frame → draw full-screen textured quad (same shader, `mix=0`). When `active.CurrentTime() >= duration - fade_seconds` → pre-seeked standby engine (`SetCurrentTime(0.0)` done earlier + `Play()`) → `Fading { t0 }`.
- `Fading`: transfer both; `mix = clamp((now - t0)/fade, 0, 1)`; draw quad with `mix`; at `mix >= 1` → pause+rewind old engine → `Solo(other)`.
`blend.hlsl`: vertex shader emits full-screen triangle; pixel shader `lerp(texA.Sample(uv), texB.Sample(uv), mix)` with `mix` in a 16-byte cbuffer. Cover-scaling folded into UV transform per engine (same math as Task 7 dst_rect, moved to UVs).
When `crossfade.enabled == false`, Task 7 single-engine path is used unchanged.

- [ ] **Step 1: Implement shader + quad path for the solo case first** (single texture through shader, `mix=0`); verify `--windowed` playback identical to Task 7.
- [ ] **Step 2: Implement dual-engine state machine;** verify in `--windowed` with the 10 s sample: loop point shows a 2 s blend, no freeze, no black flash. Try `seconds: 5.0` via config to see it clearly.
- [ ] **Step 3: Perf check:** during fade CPU roughly doubles decode (two NVDEC sessions) then returns; steady-state same as Task 7.
- [ ] **Step 4: Commit** `feat: crossfade loop via dual media engines and shader blend`

### Task 9: Wire it together — modes, apply pipeline, explorer recovery

**Files:**
- Create: `src-tauri/src/engine.rs` (orchestrator)
- Modify: `src-tauri/src/lib.rs` (remove temp harnesses)

**Interfaces:**
- Produces:
```rust
pub struct Engine { … } // owns wallpaper windows + renderers, keyed by monitor id / "span"
impl Engine {
  pub fn apply(&mut self, app: &AppHandle, cfg: &Config);  // diff current vs plan_windows(): create/destroy/resize/replace renderers
  pub fn suspend_all(&mut self); pub fn resume_all(&mut self);
  pub fn reattach_all(&mut self);   // explorer restart
  pub fn on_display_change(&mut self, app: &AppHandle, cfg: &Config); // re-enumerate + apply
}
```
- Renderer choice by `SourceKind`: Html/Url → WebViewRenderer, Video → VideoRenderer.
- `WM_DISPLAYCHANGE`: listen via a hidden message-only window or Tauri's `WindowEvent` on settings window resize? — use `RegisterClassW` message-only window in `monitors.rs` calling a channel; Engine handles.
- Liveness thread from Task 5 now calls `engine.reattach_all()`.

- [ ] **Step 1: Implement Engine + apply diffing; startup = `Engine::apply(load(config))`.**
- [ ] **Step 2: Manual verify all three modes** by editing config.json directly (settings UI comes next task): mirror on both monitors, span across, custom (html on one, video on other). Unassigned custom monitor keeps normal wallpaper.
- [ ] **Step 3: Verify explorer-restart recovery and monitor mode change via config edit + app restart.**
- [ ] **Step 4: Commit** `feat: engine orchestration for mirror/span/custom`

### Task 10: Activity watcher — pause on fullscreen

**Files:**
- Create: `src-tauri/src/activity.rs`
- Modify: `src-tauri/src/engine.rs` (none — reuse suspend_all/resume_all), `src-tauri/src/lib.rs`

**Interfaces:**
- Produces: `pub fn spawn_watcher(app: AppHandle)` — thread, every 1 s: `SHQueryUserNotificationState()`; `QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE` ⇒ emit `suspend`, `QUNS_ACCEPTS_NOTIFICATIONS` ⇒ `resume`. Debounce: state must hold for 2 consecutive polls. Respects config `pause_on_fullscreen` and manual tray pause (manual pause wins; watcher never resumes a manually paused engine). Tray `pause` item now toggles real suspend/resume + label.

- [ ] **Step 1: Implement.** **Step 2: Manual verify:** fullscreen YouTube (F11) or a game ⇒ within ~3 s Task Manager shows nyxportal ~0%; leaving fullscreen resumes video where it left off (video may skip ahead — acceptable: call `Play()` only, no seek). Manual tray Pause stays paused through fullscreen cycles.
- [ ] **Step 3: Commit** `feat: auto-suspend when fullscreen app active`

### Task 11: Settings UI

**Files:**
- Modify: `ui/settings.html`; Create: `ui/settings.css`, `ui/settings.js`
- Modify: `src-tauri/src/lib.rs` (Tauri commands), `src-tauri/src/engine.rs` (no change expected)

**Interfaces:**
- Tauri commands (all `#[tauri::command]`, invoked from settings.js):
```rust
get_state() -> { config: Config, monitors: Vec<Monitor> }
pick_file() -> Option<String>            // dialog plugin; filters: html,htm | mp4,webm,mkv,mov
apply_source(kind, path_or_url, monitor_id: Option<String>)  // None = global (mirror/span); pushes recent, saves, engine.apply
set_mode(mode) / set_toggles(run_on_startup, start_minimized, pause_on_fullscreen) / set_crossfade(enabled, seconds)
```
- `run_on_startup` delegates to autostart plugin (HKCU Run).
- UI (vanilla, dark, tasteful): left column = source picker (Browse file / URL input / recent list), right column = monitor boxes drawn to scale from `monitors` rects, mode segmented control, toggles, crossfade control (checkbox + seconds input, visible only when a video source is somewhere active). Custom mode: click monitor box → it highlights → next source pick assigns to it. Every control applies immediately (desktop is the preview).

- [ ] **Step 1: Implement commands + JS wiring (fetch state on load, re-fetch after every command).**
- [ ] **Step 2: Style it properly** — this is the one pretty surface; verify at 100% and 150% DPI.
- [ ] **Step 3: Manual verify every control** end-to-end incl. recent list click-to-apply, crossfade seconds change taking effect on next loop, startup toggle visible in Task Manager → Startup apps.
- [ ] **Step 4: Commit** `feat: settings ui`

### Task 12: Startup behavior, notifications, logging, polish

**Files:**
- Modify: `src-tauri/src/main.rs`, `lib.rs`, `engine.rs`, `wallpaper_layer.rs`
- Create: `src-tauri/src/logging.rs`

**Interfaces:**
- `start_minimized`: on launch, settings window only shown when `!cfg.start_minimized`; tray always present. (Window already exists hidden — just conditional `show()`.)
- `logging.rs`: `tracing` + `tracing-appender` daily rolling file in `%APPDATA%\nyxportal\logs`, also stderr in debug. Replace `println!/eprintln!` across crate with `tracing::{info,warn,error}`.
- Failure notifications via notification plugin: attach failed (after 3 retries), video error (`IMFMediaEngineNotify` `MF_MEDIA_ENGINE_EVENT_ERROR` → tear down that renderer, restore previous source if any, notify), config corrupt.

- [ ] **Step 1: Implement all three.** **Step 2: Verify:** corrupt the config on purpose → notification + defaults + `.bad` file; rename a video file mid-run → error notification; `start_minimized=true` → relaunch opens no window.
- [ ] **Step 3: Commit** `feat: startup modes, notifications, rolling logs`

### Task 13: Full verification pass + docs

**Files:**
- Modify: `README.md`; Create: `docs/verification-2026-07.md` (filled checklist)

- [ ] **Step 1: Run the spec's manual checklist** (icons above wallpaper; desktop clicks OK; fullscreen ⇒ ~0%; 4K24 CPU number; crossfade seam; explorer restart; monitor unplug/replug; start-minimized; startup after reboot — reboot check may be deferred, note it). Record each result with actual numbers in `docs/verification-2026-07.md`.
- [ ] **Step 2: `build.ps1 -Cmd clippy` clean; `-Cmd test` green.**
- [ ] **Step 3: Update README** (features, config schema, build/run, known limitations: muted audio, no ingest).
- [ ] **Step 4: Commit** `docs: verification results and readme`

---

## Self-review notes

- Spec coverage: sources (T6/T7), crossfade (T8), multi-monitor modes (T4/T9), settings UI + toggles (T11), tray (T2/T10), pause-on-fullscreen (T10), startup/minimized (T11/T12), error handling (T5/T12), logging (T12), single instance (T2), verification (T13). Video ingest: out of scope per spec.
- Sequencing: riskiest first (attach in T5 right after minimal scaffold; MF renderer before UI).
- Win32-heavy tasks use manual verification instead of unit tests by design; pure logic (T3/T4) is TDD.
