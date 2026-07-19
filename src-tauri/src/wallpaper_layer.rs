#![cfg(windows)]
//! Reparents our windows into the Windows wallpaper layer (behind desktop icons).
//!
//! Attach order (first success wins):
//! 1. Ask Progman to spawn the WorkerW layer (undocumented msg 0x052C).
//! 2. Win11 24H2+: WorkerW is a *child* of Progman.
//! 3. Classic: WorkerW is the top-level *sibling after* the window owning SHELLDLL_DefView.
//! 4. Fallback: parent directly under Progman and push to the bottom of its z-order.

use crate::monitors::Rect;
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GetWindowRect, IsWindow, SendMessageTimeoutW,
    SetParent, SetWindowPos, HWND_BOTTOM, SMTO_NORMAL, SWP_NOACTIVATE, SWP_NOZORDER,
};

fn spawn_worker_w(progman: HWND) {
    unsafe {
        let mut result: usize = 0;
        let _ = SendMessageTimeoutW(
            progman,
            0x052C,
            WPARAM(0xD),
            LPARAM(0x1),
            SMTO_NORMAL,
            1000,
            Some(&mut result),
        );
    }
}

/// Classic layout: find the WorkerW that sits after the SHELLDLL_DefView owner.
fn classic_worker_w() -> Option<HWND> {
    struct Ctx {
        target: Option<HWND>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> windows::core::BOOL {
        let ctx = &mut *(lp.0 as *mut Ctx);
        if FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), None).is_ok() {
            if let Ok(w) = FindWindowExW(None, Some(hwnd), w!("WorkerW"), None) {
                ctx.target = Some(w);
            }
        }
        windows::core::BOOL(1)
    }
    let mut ctx = Ctx { target: None };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut _ as isize));
    }
    ctx.target
}

fn try_parent(child: HWND, host: HWND) -> bool {
    unsafe { IsWindow(Some(host)).as_bool() && SetParent(child, Some(host)).is_ok() }
}

/// Attach `hwnd` behind the desktop icons. Returns the host it was parented under.
pub fn attach(hwnd: HWND) -> anyhow::Result<HWND> {
    let progman = unsafe { FindWindowW(w!("Progman"), None) }
        .map_err(|e| anyhow::anyhow!("Progman not found: {e}"))?;
    spawn_worker_w(progman);

    // Modern (Win11 24H2+): WorkerW child of Progman.
    if let Ok(worker) = unsafe { FindWindowExW(Some(progman), None, w!("WorkerW"), None) } {
        if try_parent(hwnd, worker) {
            return Ok(worker);
        }
    }
    // Classic sibling scan.
    if let Some(worker) = classic_worker_w() {
        if try_parent(hwnd, worker) {
            return Ok(worker);
        }
    }
    // Fallback: directly under Progman, at the bottom.
    if try_parent(hwnd, progman) {
        unsafe {
            let _ = SetWindowPos(hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                    | SWP_NOACTIVATE);
        }
        return Ok(progman);
    }
    anyhow::bail!("all wallpaper attach strategies failed")
}

pub fn detach(hwnd: HWND) {
    unsafe {
        let _ = SetParent(hwnd, None);
    }
}

pub fn host_alive(host: HWND) -> bool {
    unsafe { IsWindow(Some(host)).as_bool() }
}

/// Position an attached child using virtual-screen coordinates.
/// Child coords are relative to the host's origin, which may be negative in
/// virtual-screen space (multi-monitor), so we translate.
pub fn position(hwnd: HWND, host: HWND, rect: Rect) -> anyhow::Result<()> {
    unsafe {
        let mut host_rect = windows::Win32::Foundation::RECT::default();
        GetWindowRect(host, &mut host_rect)?;
        SetWindowPos(
            hwnd,
            None,
            rect.x - host_rect.left,
            rect.y - host_rect.top,
            rect.w,
            rect.h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )?;
    }
    Ok(())
}

/// Silence unused warning until the engine consumes LRESULT-typed items.
#[allow(dead_code)]
fn _types(_: LRESULT) {}
