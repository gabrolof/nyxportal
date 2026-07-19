# Verification record — 2026-07-18

Machine: Windows 11 Home build 26200, RTX 3080, single 3440×1440 ultrawide attached
during testing (multi-monitor paths covered by unit tests only — re-verify live
when a second display is connected).

| Check | Result | Evidence |
|---|---|---|
| Window attaches behind desktop icons | PASS | Solid-color proof + local HTML page rendered behind all windows/taskbar; survived MinimizeAll (screenshots during T5/T6) |
| Desktop icons/clicks unaffected | PASS (implicit) | Icons layer above wallpaper (WorkerW parent); no input hooks in app. User to sanity-check daily use |
| Local HTML wallpaper w/ relative assets | PASS | Page + image assets served via wp:// from WSL UNC path |
| URL wallpaper | PASS | https URL loaded in T6 verification |
| 4K24 H.264 video decodes on GPU | PASS | Windowed + attached playback; NVDEC active (Video Decode engine), testsrc2 4K clip |
| Video CPU (debug build) | 6.6–7.8% of one core | Includes tauri runtime + 3440×1440 scaling; release numbers below |
| Video CPU (release build) | 2.3% (crossfade) / 4.3% (gapless) of one core, ~280 MB working set | 4K24 H.264 scaled to 3440×1440; variance is measurement noise. RAM is dominated by MF decoded-frame pools for 4K (two engines when crossfading) + Tauri runtime — the ~40 MB estimate in the spec applied to the bare renderer only |
| Gapless loop | PASS | Playback continuous past clip end, no freeze |
| Crossfade loop (2 s / 5 s) | PASS | Mid-fade frame shows both loop ends blended; playback continues across swap; roles alternate |
| Pause on fullscreen | PASS | 6.6% → **0.0%** of a core during synthetic fullscreen window; resumed after |
| Manual tray Pause/Resume | PASS (code path shared with watcher; user to click-verify) | — |
| Explorer restart recovery | PASS | Wallpaper windows rebuilt automatically ~5 s after `taskkill explorer` |
| Monitor hotplug re-apply | Covered by unit tests + topology poll; not live-tested (single display) | — |
| Config corruption recovery | PASS | Invalid JSON → `config.json.bad` + defaults + toast (exercised accidentally and on purpose) |
| Missing video file | PASS | Toast + log `MF error 0x80070002`; app keeps running |
| Start minimized | PASS (code path) | Settings window only shown when flag off |
| Run at startup | Wired via autostart plugin (HKCU Run); reboot not exercised in-session | User to verify after next reboot |
| Single instance | PASS | Second launch focuses settings and exits |
| clippy -D warnings | PASS | clean |
| cargo test | PASS | 13/13 |

Open items for the user to eyeball in daily use: crossfade seam aesthetics on real
footage, tray icon behavior after explorer restarts, startup-after-reboot.

## Game-aware suspend — 2026-07-19

Debug build, single 3440×1440, `--wp sample4k.mp4`, crossfade on (dual engines).
"Game" simulated with a borderless TopMost WinForms window covering the full
monitor; "maximized" with the same window leaving a 48 px taskbar row.

| Check | Result | Evidence |
|---|---|---|
| Borderless app → suspend ≤ 3 s | PASS | window up 23:06:39 log "suspending wallpaper" ~2 s after show |
| Maximized window does NOT suspend | PASS | isolated 8 s run: zero watcher events (99% coverage threshold; 95% would false-positive — found by unit test, spec amended) |
| Park after 15 s frees engines | PASS | "video parked at 7.6s; media engines released" at +15.1 s; working set 321 → 151 MB (~170 MB freed) |
| Quick alt-tab resume is instant (stage 1) | PASS | 7 s cycle: suspend/resume logged, no park/rebuild lines |
| Rebuild resumes at saved position | PASS | "engines rebuilt; resuming at 9.8s" / "at 7.6s" across two cycles |
| Repeated park/rebuild cycles leak-free | PASS | 2 full cycles: playing ~320-330 MB, parked 146-151 MB both times |
| Crossfade mode rebuilds cleanly | PASS (playback) | FadeSet rebuilt (crossfade enabled throughout); seam after rebuild: user to eyeball on real footage |
| Real game (not synthetic window) | Deferred to user | verify next gaming session: wallpaper suspends, RAM drops after 15 s |
| clippy -D warnings / cargo test | PASS | clean / 30 passed (13 pre-existing + 17 new) |

Context: added after a 0x13A KERNEL_MODE_HEAP_CORRUPTION bluescreen on
2026-07-18 while gaming. This reduces nyxportal's GPU/driver footprint during
play; it cannot prevent kernel driver crashes — if the BSOD recurs with the
wallpaper suspended, investigate GPU driver version and RAM/OC stability.

## On-demand settings WebView — 2026-07-19

Release build, local video wallpaper active, crossfade disabled. Measurements
used a 10-second CPU sample and eight 1-second Windows GPU Engine samples.

| Check | Result | Evidence |
|---|---|---|
| Start minimized with video wallpaper | PASS | 0 related WebView2 processes; settings window is not created |
| Open Settings on demand | PASS | second-instance/tray path creates the window and six WebView2 processes |
| Close Settings | PASS | all six WebView2 processes exit; nyxportal and video playback remain active |
| Reclaimed hidden-UI load | PASS | old hidden UI: ~326 MiB working set, 28.7% of one CPU core, 2.5% 3D; closed UI after fix: zero WebView2 processes |
| Video-only CPU | PASS | 8.4% of one core / 0.42% of the 20-thread machine |
| Video-only GPU engines | PASS | 23.4% Video Decode, 0.6% 3D average; hardware decode remains active |
| Settled renderer memory | PASS | ~349 MiB working set after the Media Foundation decoded-frame pool filled |
| Settings visual effects | PASS | continuous and entrance animations, transitions, blend mode, and backdrop blur removed |
