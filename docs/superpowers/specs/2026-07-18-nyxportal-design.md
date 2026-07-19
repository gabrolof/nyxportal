# nyxportal — design spec

**Date:** 2026-07-18
**Status:** approved-pending-user-review
**Target machine:** Windows 11 Home (build 26200), NVIDIA RTX 3080, multi-monitor. Development happens from WSL2; the app is a native Windows binary.

## What it is

A personal live-wallpaper app: a single Rust binary that renders live content — local HTML files, URLs, or looping videos — as the Windows desktop wallpaper, behind the desktop icons and beneath all application windows. Built for personal use; no installer, no auto-update, no store.

Example content: an animated local page in `~/wallpapers/synthwave/index.html`.

## Requirements

1. Wallpaper sources: local HTML file, URL, or local video file (`.mp4`, `.webm`, `.mkv`, `.mov`).
2. Videos loop. Optional **crossfade loop**: the last N seconds (default 2, configurable) blend into the start of the next iteration.
3. 4K @ 24 fps video must play with minimal CPU/GPU impact (hardware decode via NVDEC).
4. Multi-monitor: user selects **mirror** (same wallpaper on every display), **span** (one surface across all displays), or **custom** (a source per display).
5. On launch, a settings window opens: pick wallpaper, monitor mode, run-on-startup, start-minimized-to-tray, pause-on-fullscreen, crossfade settings. If start-minimized is set, subsequent launches go straight to the tray without opening the window.
6. Pause-on-fullscreen: when any application is fullscreen, wallpaper rendering suspends to ~zero CPU/GPU; resumes when fullscreen ends.
7. System tray icon: Open settings · Pause/Resume · Quit.

Out of scope for v1: audio from wallpapers (videos play muted), wallpaper galleries/downloads, video ingest/transcoding (revisit only if a real file fails hardware decode), interactivity with the wallpaper (mouse events stay with the desktop), macOS/Linux desktops.

## Architecture

Rust + **Tauri v2** (wry/WebView2 underneath) for windowing, tray, IPC, and the settings UI. **windows-rs** for Win32/COM interop.

```
┌─ nyxportal.exe (Rust, Tauri v2) ────────────────────────────┐
│  Core (Rust)                                                │
│  ├─ wallpaper layer (WorkerW attach)                        │
│  ├─ monitor manager (mirror / span / custom)                │
│  ├─ activity watcher (fullscreen ⇒ suspend renderers)       │
│  ├─ config  (%APPDATA%\nyxportal\config.json)               │
│  └─ tray  (Open settings · Pause/Resume · Quit)             │
│                                                             │
│  Renderer boundary — each wallpaper window hosts ONE of:    │
│  ├─ WebViewRenderer (WebView2): HTML files & URLs           │
│  └─ NativeVideoRenderer (Media Foundation → D3D11):         │
│     gapless loop + 2s shader crossfade                      │
│                                                             │
│  Settings window (WebView2, local HTML UI)                  │
└─────────────────────────────────────────────────────────────┘
```

### Wallpaper layer (WorkerW attach)

The desktop icons live in a `SHELLDLL_DefView` under `Progman`/`WorkerW`. Sending `Progman` message `0x052C` makes Windows create a `WorkerW` layer behind the icons but above the static wallpaper. Our borderless windows are reparented (`SetParent`) into that layer.

Windows 11 24H2+ changed the window hierarchy (`WorkerW` becomes a child of `Progman` rather than a sibling). Implementation tries the modern method first, then falls back to the classic sibling-scan; both approaches are established.

Positioning uses virtual-screen coordinates mapped into the WorkerW coordinate space. The process is per-monitor-DPI-aware v2.

### Renderer boundary

A wallpaper window is driven by a `Renderer` (trait): `resize`, `suspend`, `resume`, `destroy`. Two implementations:

- **WebViewRenderer** — a wry/WebView2 view. HTML files load via a custom asset protocol rooted at the file's directory (relative assets work, no CORS surprises); URLs load directly. Suspend = hide + `ICoreWebView2_3::TrySuspend`; resume = show + navigate-resume. WebView2 processes only exist while an HTML/URL wallpaper is active or the settings window is open.
- **NativeVideoRenderer** — Media Foundation `IMFMediaEngine` decoding (NVDEC via D3D11VA) into D3D11 textures, presented on a `DirectComposition` surface. ~40 MB RAM, ~1% of one core for 4K24.
  - *Plain loop:* `IMFMediaEngine` native loop (gapless).
  - *Crossfade loop:* two `IMFMediaEngine` instances on the same file. Engine B starts (paused, pre-rolled at t=0) and, `fade` seconds before engine A reaches its end, both render and a pixel shader blends A→B over the fade window; then roles swap. Fade duration configurable, default 2.0 s.
  - Videos play muted.

### Monitor manager

Enumerates displays (`EnumDisplayMonitors` + `DisplayConfig` device paths as stable IDs). Modes:

- **mirror:** one wallpaper window per monitor, all with the same source, each scaled to fill its monitor (cover semantics).
- **span:** one window covering the virtual-screen bounding rect.
- **custom:** per-monitor source assignment; monitors with no assignment keep the normal Windows wallpaper.

`WM_DISPLAYCHANGE`/device events trigger re-enumeration and re-layout. Assignments persist by device path, so re-plugged monitors keep their wallpaper.

### Activity watcher (pause-on-fullscreen)

Polls `SHQueryUserNotificationState` every ~1 s. `QUNS_BUSY`, `QUNS_RUNNING_D3D_FULL_SCREEN`, or `QUNS_PRESENTATION_MODE` ⇒ suspend all renderers. Back to `QUNS_ACCEPTS_NOTIFICATIONS` ⇒ resume. Manual tray Pause overrides the watcher until Resume.

### Config

`%APPDATA%\nyxportal\config.json`, serde-serialized, with `schema_version`:

```json
{
  "schema_version": 1,
  "mode": "mirror | span | custom",
  "source": { "kind": "html|url|video", "path_or_url": "..." },
  "custom_assignments": { "<monitor-device-path>": { "kind": "...", "path_or_url": "..." } },
  "crossfade": { "enabled": true, "seconds": 2.0 },
  "run_on_startup": false,
  "start_minimized": false,
  "pause_on_fullscreen": true,
  "recent": [ { "kind": "...", "path_or_url": "..." } ]
}
```

`run_on_startup` writes/removes an `HKCU\...\Run` registry value. Corrupt config ⇒ renamed to `config.json.bad`, defaults used, tray notification.

### Settings UI

A Tauri window with a local HTML/JS UI (no framework needed; styled well — this is the one deliberately pretty surface). Contents: wallpaper picker (file dialog + URL field + recent list), monitor layout with monitors drawn as boxes and mode selector (custom mode: click a monitor to assign), toggles (startup, start-minimized, pause-on-fullscreen), crossfade toggle + duration. Selecting a wallpaper applies immediately — the desktop is the preview. Closing the window leaves the app in the tray.

Startup flow: read config → attach wallpapers → open settings window unless `start_minimized`.

## Error handling

- **Attach failure:** retry modern then classic method ×3; on failure, tray notification and idle (no wallpaper windows).
- **explorer.exe restart** destroys WorkerW: a liveness poll (every ~2 s, `IsWindow` on the host) detects it and re-runs the attach + re-layout automatically.
- **Video decode error** (MF error event): tray notification with file name; wallpaper window torn down; previous working source restored if available.
- **URL load failure:** WebView2's error page shows; tray notification. No retry loop.
- **Monitor changes:** re-enumerate, re-layout; unknown new monitors fall back to mirror of the main source (mode unchanged in config).
- **Single instance:** named mutex; a second launch signals the first to open its settings window and exits.
- **Logging:** rolling file log at `%APPDATA%\nyxportal\logs\`.

## Testing & verification

- **Unit tests (cargo):** config serde + migration/corruption handling; monitor layout math (span rect, mirror scaling/cover math, custom assignment persistence and fallback).
- **`--windowed` debug flag:** runs any renderer in a normal top-level window (no WorkerW attach) for fast iteration on player/crossfade/UI.
- **Manual checklist on the real machine:** icons render above wallpaper; clicks on desktop still work; Task Manager ≈0% CPU/GPU for nyxportal during a fullscreen game; 4K24 video CPU within budget; crossfade seam looks right; explorer restart recovers; monitor unplug/replug recovers; start-minimized honored; startup toggle survives reboot.

## Build & dev workflow

- Repo: `~/dev/nyxportal` (WSL filesystem). Windows-side Rust toolchain (rustup, MSVC Build Tools) builds it; builds are driven from WSL via `powershell.exe`. If MSVC-over-`\\wsl$` proves slow or flaky, set `CARGO_TARGET_DIR` to a Windows-drive path.
- Prereqs to install (plan phase 0): Rust (Windows host), VS Build Tools (MSVC linker), Tauri CLI. WebView2 runtime ships with Windows 11.
- Layout: `src-tauri/` (Rust core), `ui/` (settings window HTML/JS), `docs/`.

## Phasing (single continuous build, but in this order)

1. **Attach proof:** borderless window colored solid, attached behind icons, surviving explorer restart. The riskiest Win32 code proven first.
2. **WebViewRenderer:** HTML/URL wallpapers on one monitor.
3. **NativeVideoRenderer:** plain gapless loop, then dual-engine crossfade.
4. **Monitor manager:** mirror/span/custom + display-change handling.
5. **Settings UI + config + tray + startup/minimize behavior.**
6. **Activity watcher + suspension paths.**
7. **Verification checklist run.**
