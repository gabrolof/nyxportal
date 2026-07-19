#![cfg(windows)]
pub mod dx;
pub mod park;
pub mod video;
pub mod webview;

use crate::monitors::Rect;

/// A live wallpaper surface. Implementations: WebView2 (html/url), Media Foundation (video).
///
/// Window handles cross thread boundaries as `isize` so the engine can live in
/// shared state; the Win32 calls behind these methods are cross-thread safe.
pub trait Renderer: Send {
    /// Drop resource usage to ~zero. Idempotent.
    fn suspend(&mut self);
    /// Undo `suspend`. Idempotent.
    fn resume(&mut self);
    /// Reposition/resize (virtual-screen coordinates, translated by the wallpaper layer).
    fn resize(&mut self, rect: Rect);
    /// Raw HWND of the window this renderer draws into.
    fn hwnd(&self) -> isize;
    /// True while the renderer's own window still exists (it dies with its
    /// host when explorer restarts — children are destroyed with parents).
    fn window_alive(&self) -> bool {
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(
                windows::Win32::Foundation::HWND(self.hwnd() as *mut _),
            ))
            .as_bool()
        }
    }
    /// True while the wallpaper-layer host window still exists (explorer alive).
    fn host_alive(&self) -> bool;
    /// Re-run the wallpaper attach after the host died (explorer restart).
    fn reattach(&mut self, rect: Rect) -> anyhow::Result<()>;
    /// Tear down the renderer and its window.
    fn destroy(self: Box<Self>);
}
