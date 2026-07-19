# nyxportal

Personal live-wallpaper app for Windows 11: renders **local HTML**, **URLs**, or
**hardware-decoded looping video** (optional shader crossfade between loop
iterations) behind the desktop icons. Rust + Tauri v2; HTML/URL wallpapers run in
WebView2, video runs in a native Media Foundation → D3D11 renderer (NVDEC decode,
~0 CPU).

## Install

1. Open the [latest release](https://github.com/gabrolof/nyxportal/releases/latest).
2. Download `nyxportal_<version>_x64-setup.exe`.
3. Run it. The per-user installer does not require administrator access.

The installer is currently unsigned, so Windows SmartScreen may ask you to
confirm that you want to run it. Release installers are built automatically on
GitHub's Windows runners from the tagged source in this repository.

## Features

- Wallpaper sources: `.html`, any URL, `.mp4` / `.webm` / `.mkv` / `.mov`
- Gapless video loop, or **crossfade loop** (dual decoder + HLSL blend, configurable seconds)
- Multi-monitor: **mirror** / **span** / **custom** (per-display sources)
- **Auto-pause while games run**: detects borderless-windowed games (foreground
  window covering a monitor), not just exclusive fullscreen; after 15 s suspended
  the video decoder is fully released (~170 MB freed for 4K, verified) and
  playback resumes at the same position when the game closes
- Tray app: Open settings · Pause/Resume · Quit; optional run-at-startup and start-minimized
- Settings UI exists only while open; closing it releases its WebView2 processes completely
- Survives `explorer.exe` restarts (auto reattach/rebuild) and monitor hotplug
- Settings UI (opens on launch unless start-minimized): pick sources, assign displays, toggles
- Config: `%APPDATA%\nyxportal\config.json` · Logs: `%APPDATA%\nyxportal\logs\`

## Build an installer from source

Build on a Windows 11 computer. WSL and Node.js are not required.

### 1. Install the build tools

Open PowerShell and run:

```powershell
winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
winget install --id Rustlang.Rustup -e
```

Restart PowerShell after installation, then select Rust's Windows toolchain:

```powershell
rustup default stable-msvc
```

### 2. Download the source

Use Git, or download and extract the repository's **Code → Download ZIP** archive:

```powershell
git clone https://github.com/gabrolof/nyxportal.git
cd nyxportal
```

### 3. Build the installer

From the repository folder:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build.ps1 -Cmd installer
```

The script installs the Tauri CLI on its first run, compiles the application,
and creates:

```text
%LOCALAPPDATA%\nyxportal-target\release\bundle\nsis\nyxportal_<version>_x64-setup.exe
```

Other development commands use the same script:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build.ps1 -Cmd test
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build.ps1 -Cmd clippy
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build.ps1 -Cmd run
```

### Debug harnesses

```text
nyxportal.exe --attach-test              # solid color behind icons (attach proof)
nyxportal.exe --wp <path-or-url>         # one-off wallpaper, overrides config source
nyxportal.exe --windowed <video>         # video renderer in a normal window
       ... --crossfade <seconds>         # force crossfade for the above
```

## How it works

Sending `Progman` the undocumented `0x052C` message makes Windows create a
`WorkerW` layer behind the desktop icons; our borderless windows are reparented
into it (`src-tauri/src/wallpaper_layer.rs`, with Win11-24H2, classic-sibling and
Progman fallbacks). Each window is driven by a `Renderer`:

- `renderer/webview.rs` — WebView2; local HTML served via the `wp://` custom
  protocol rooted at the file's folder; suspension via `TrySuspend`.
- `renderer/video.rs` — `IMFMediaEngine` with DXGI device manager (NVDEC) on a
  D3D11 flip swapchain; crossfade runs two engines into textures blended by
  `renderer/blend.hlsl`.

Known limitations (by design, v1): wallpapers are muted; no video ingest/transcode
(anything NVDEC decodes plays fine); wallpaper is non-interactive; games played in
a small (non-fullscreen) window are not detected by auto-pause — use the tray
Pause if needed.

Docs: spec `docs/superpowers/specs/2026-07-18-nyxportal-design.md`, plan
`docs/superpowers/plans/2026-07-18-nyxportal.md`, verification
`docs/verification-2026-07.md`.
