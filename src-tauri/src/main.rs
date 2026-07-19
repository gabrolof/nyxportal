#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Shared WebView2 environment flag: wallpaper pages must autoplay media without gestures.
    #[cfg(windows)]
    std::env::set_var(
        "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
        "--autoplay-policy=no-user-gesture-required",
    );
    nyxportal_lib::run_app()
}
