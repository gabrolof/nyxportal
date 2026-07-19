# nyxportal

Personal live-wallpaper app for Windows 11: renders **local HTML**, **URLs**, or
**hardware-decoded looping video** (optional shader crossfade between loop
iterations) behind the desktop icons. Rust + Tauri v2; HTML/URL wallpapers run in
WebView2, video runs in a native Media Foundation → D3D11 renderer (NVDEC decode,
~0 CPU).

## Features

- Wallpaper sources: `.html`, any URL, `.mp4` / `.webm` / `.mkv` / `.mov`
- Gapless video loop, or **crossfade loop** (dual decoder + HLSL blend, configurable seconds)
- Multi-monitor: **mirror** / **span** / **custom** (per-display sources)
- **Auto-pause while games run**: detects borderless-windowed games (foreground
  window covering a monitor), not just exclusive fullscreen; after 15 s suspended
  the video decoder is fully released (~170 MB freed for 4K, verified) and
  playback resumes at the same position when the game closes
- Tray app: Open settings · Pause/Resume · Quit; optional run-at-startup and start-minimized
- Survives `explorer.exe` restarts (auto reattach/rebuild) and monitor hotplug
- Settings UI (opens on launch unless start-minimized): pick sources, assign displays, toggles
- Config: `%APPDATA%\nyxportal\config.json` · Logs: `%APPDATA%\nyxportal\logs\`

## Build & run (repo lives in WSL, builds on the Windows host)

```bash
# from WSL
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/build.ps1 -Cmd build   # or: test | clippy | run
```

Toolchain (installed via winget): rustup (stable-msvc), VS Build Tools (VCTools).
Build artifacts go to `%LOCALAPPDATA%\nyxportal-target` (`CARGO_TARGET_DIR` in
`scripts/build.ps1`). The release binary is written to that directory's
`release\nyxportal.exe` path.

### Installer

NSIS setup exe (per-user install, no admin needed). npx must run through cmd
with a drive-mapped cwd — npm/cmd can't work from a `\\wsl.localhost` UNC path:

```bash
# from WSL
cmd.exe /c 'pushd \\wsl.localhost\<Distro>\path\to\nyxportal && set CARGO_TARGET_DIR=%LOCALAPPDATA%\nyxportal-target&& set PATH=%USERPROFILE%\.cargo\bin;%PATH%&& npx --yes @tauri-apps/cli@2 build && popd'
```

Replace `<Distro>` and `path\to\nyxportal` with your WSL distribution and checkout
path. Output: `%LOCALAPPDATA%\nyxportal-target\release\bundle\nsis\nyxportal_<version>_x64-setup.exe`.
Installs to `%LOCALAPPDATA%\Programs\nyxportal`; uninstall via Windows Apps.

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
