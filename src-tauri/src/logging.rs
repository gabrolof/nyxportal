//! Rolling file log in %APPDATA%\nyxportal\logs (daily), plus stderr in debug builds.

use std::path::PathBuf;

fn log_dir() -> PathBuf {
    let appdata = std::env::var_os("APPDATA").expect("APPDATA is set on Windows");
    PathBuf::from(appdata).join("nyxportal").join("logs")
}

/// Returns a guard that must stay alive for the whole process.
pub fn init() -> tracing_appender::non_blocking::WorkerGuard {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let file_appender = tracing_appender::rolling::daily(log_dir(), "nyxportal.log");
    let (file_writer, guard) = tracing_appender::non_blocking(file_appender);

    let file_layer = tracing_subscriber::fmt::layer()
        .with_writer(file_writer)
        .with_ansi(false)
        .with_target(false);

    let registry = tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new("info"))
        .with(file_layer);

    #[cfg(debug_assertions)]
    let registry = registry.with(tracing_subscriber::fmt::layer().with_target(false));

    registry.init();
    guard
}
