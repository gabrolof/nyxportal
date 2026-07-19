use crate::config::{Config, Mode, Source};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Monitor {
    /// Stable display device path (survives replug); used as config key.
    pub id: String,
    /// Position/size in virtual-screen pixels.
    pub rect: Rect,
    pub is_primary: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WindowPlan {
    pub rect: Rect,
    pub source: Source,
    /// None = the single span window.
    pub monitor_id: Option<String>,
}

pub fn span_rect(mons: &[Monitor]) -> Rect {
    let x0 = mons.iter().map(|m| m.rect.x).min().unwrap_or(0);
    let y0 = mons.iter().map(|m| m.rect.y).min().unwrap_or(0);
    let x1 = mons.iter().map(|m| m.rect.x + m.rect.w).max().unwrap_or(0);
    let y1 = mons.iter().map(|m| m.rect.y + m.rect.h).max().unwrap_or(0);
    Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
}

/// Decide which wallpaper windows should exist for this config + monitor set.
pub fn plan_windows(cfg: &Config, mons: &[Monitor]) -> Vec<WindowPlan> {
    match cfg.mode {
        Mode::Mirror => match &cfg.source {
            None => vec![],
            Some(src) => mons
                .iter()
                .map(|m| WindowPlan {
                    rect: m.rect,
                    source: src.clone(),
                    monitor_id: Some(m.id.clone()),
                })
                .collect(),
        },
        Mode::Span => match &cfg.source {
            None => vec![],
            Some(src) => {
                if mons.is_empty() {
                    vec![]
                } else {
                    vec![WindowPlan { rect: span_rect(mons), source: src.clone(), monitor_id: None }]
                }
            }
        },
        Mode::Custom => mons
            .iter()
            .filter_map(|m| {
                cfg.custom_assignments.get(&m.id).map(|src| WindowPlan {
                    rect: m.rect,
                    source: src.clone(),
                    monitor_id: Some(m.id.clone()),
                })
            })
            .collect(),
    }
}

/// Win32 enumeration. Returns monitors with stable device-path ids.
#[cfg(windows)]
pub fn enumerate() -> Vec<Monitor> {
    use windows::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
        DISPLAYCONFIG_TARGET_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
    };
    use windows::core::BOOL;
    use windows::Win32::Foundation::{LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
    };

    const MONITORINFOF_PRIMARY: u32 = 1;

    // 1) GDI monitors: rects + \\.\DISPLAYn names + primary flag.
    struct GdiMon {
        device: String, // \\.\DISPLAY1
        rect: Rect,
        primary: bool,
    }
    unsafe extern "system" fn cb(hmon: HMONITOR, _hdc: HDC, _rc: *mut RECT, lp: LPARAM) -> BOOL {
        let out = &mut *(lp.0 as *mut Vec<GdiMon>);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, &mut info.monitorInfo).as_bool() {
            let r = info.monitorInfo.rcMonitor;
            let device = String::from_utf16_lossy(
                &info.szDevice[..info.szDevice.iter().position(|c| *c == 0).unwrap_or(0)],
            );
            out.push(GdiMon {
                device,
                rect: Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top },
                primary: (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
            });
        }
        BOOL(1)
    }
    let mut gdi: Vec<GdiMon> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(cb),
            LPARAM(&mut gdi as *mut _ as isize),
        );
    }

    // 2) DisplayConfig: map \\.\DISPLAYn (source name) → monitor device path (stable id).
    let mut source_to_path: std::collections::HashMap<String, String> = Default::default();
    unsafe {
        let (mut n_path, mut n_mode) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut n_path, &mut n_mode).is_ok() {
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); n_path as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); n_mode as usize];
            if QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut n_path,
                paths.as_mut_ptr(),
                &mut n_mode,
                modes.as_mut_ptr(),
                None,
            )
            .is_ok()
            {
                paths.truncate(n_path as usize);
                for p in &paths {
                    let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
                    src.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
                    src.header.size = std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
                    src.header.adapterId = p.sourceInfo.adapterId;
                    src.header.id = p.sourceInfo.id;
                    let mut tgt = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
                    tgt.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
                    tgt.header.size = std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
                    tgt.header.adapterId = p.targetInfo.adapterId;
                    tgt.header.id = p.targetInfo.id;
                    if DisplayConfigGetDeviceInfo(&mut src.header) == 0
                        && DisplayConfigGetDeviceInfo(&mut tgt.header) == 0
                    {
                        let sname = String::from_utf16_lossy(
                            &src.viewGdiDeviceName[..src
                                .viewGdiDeviceName
                                .iter()
                                .position(|c| *c == 0)
                                .unwrap_or(0)],
                        );
                        let tpath = String::from_utf16_lossy(
                            &tgt.monitorDevicePath[..tgt
                                .monitorDevicePath
                                .iter()
                                .position(|c| *c == 0)
                                .unwrap_or(0)],
                        );
                        source_to_path.insert(sname, tpath);
                    }
                }
            }
        }
    }

    gdi.into_iter()
        .map(|g| Monitor {
            id: source_to_path.get(&g.device).cloned().unwrap_or(g.device.clone()),
            rect: g.rect,
            is_primary: g.primary,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Crossfade, SourceKind};
    use std::collections::BTreeMap;

    fn mon(id: &str, x: i32, y: i32, w: i32, h: i32, primary: bool) -> Monitor {
        Monitor { id: id.into(), rect: Rect { x, y, w, h }, is_primary: primary }
    }

    fn src(name: &str) -> Source {
        Source { kind: SourceKind::Html, path_or_url: name.into() }
    }

    fn two_monitors() -> Vec<Monitor> {
        vec![mon("A", 0, 0, 2560, 1440, true), mon("B", 2560, -200, 1920, 1080, false)]
    }

    fn cfg(mode: Mode, source: Option<Source>, custom: BTreeMap<String, Source>) -> Config {
        Config {
            schema_version: 1,
            mode,
            source,
            custom_assignments: custom,
            crossfade: Crossfade::default(),
            run_on_startup: false,
            start_minimized: false,
            pause_on_fullscreen: true,
            recent: vec![],
        }
    }

    #[test]
    fn span_rect_bounds_all_monitors() {
        assert_eq!(span_rect(&two_monitors()), Rect { x: 0, y: -200, w: 4480, h: 1640 });
    }

    #[test]
    fn mirror_one_plan_per_monitor_same_source() {
        let plans = plan_windows(&cfg(Mode::Mirror, Some(src("wp.html")), BTreeMap::new()), &two_monitors());
        assert_eq!(plans.len(), 2);
        assert!(plans.iter().all(|p| p.source == src("wp.html")));
        assert_eq!(plans[0].monitor_id.as_deref(), Some("A"));
        assert_eq!(plans[1].rect, Rect { x: 2560, y: -200, w: 1920, h: 1080 });
    }

    #[test]
    fn mirror_without_source_plans_nothing() {
        assert!(plan_windows(&cfg(Mode::Mirror, None, BTreeMap::new()), &two_monitors()).is_empty());
    }

    #[test]
    fn span_single_window_covering_bounds() {
        let plans = plan_windows(&cfg(Mode::Span, Some(src("wp.html")), BTreeMap::new()), &two_monitors());
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].monitor_id, None);
        assert_eq!(plans[0].rect, Rect { x: 0, y: -200, w: 4480, h: 1640 });
    }

    #[test]
    fn custom_assigns_per_monitor_and_skips_unassigned_and_absent() {
        let mut custom = BTreeMap::new();
        custom.insert("B".to_string(), src("b.mp4"));
        custom.insert("GONE".to_string(), src("gone.mp4")); // absent monitor: ignored
        let plans = plan_windows(&cfg(Mode::Custom, Some(src("unused.html")), custom), &two_monitors());
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].monitor_id.as_deref(), Some("B"));
        assert_eq!(plans[0].source, src("b.mp4"));
    }
}
