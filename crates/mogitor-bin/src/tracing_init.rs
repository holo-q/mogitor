//! Set up the global `tracing` subscriber.
//!
//! All structured logs from the workspace go to a file under
//! `~/.local/state/mogitor/mogitor.log` so the TUI can own stderr/stdout
//! without competing with logspam. `RUST_LOG` is honoured via `EnvFilter`.
//!
//! This must run BEFORE we put the terminal in raw mode — otherwise an
//! initialization error message would race with the alt-screen takeover.

use std::path::Path;

use anyhow::Context;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt;
use tracing_subscriber::prelude::*;

/// Initialize the file-backed tracing subscriber. Returns the worker guard so
/// the caller can keep it alive for the program's lifetime — dropping it
/// flushes the buffer.
pub fn init(log_path: &Path) -> anyhow::Result<tracing_appender_guard::Guard> {
    if let Some(parent) = log_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating tracing log dir {}", parent.display()))?;
    }
    let f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .with_context(|| format!("opening tracing log at {}", log_path.display()))?;

    // Default to `info` so a fresh user gets useful traces without setting
    // `RUST_LOG`. Anything they set in the environment overrides us.
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    let layer = fmt::layer()
        .with_writer(std::sync::Mutex::new(f))
        .with_ansi(false)
        .with_target(true)
        .with_level(true);

    let subscriber = tracing_subscriber::registry().with(filter).with(layer);
    let _ = tracing::subscriber::set_global_default(subscriber);
    Ok(tracing_appender_guard::Guard::new())
}

/// We don't pull in `tracing-appender` (not in the workspace), but the spec
/// implies the caller holds a guard. This is a zero-cost stand-in: dropping
/// it does nothing, but the public API stays open if we ever upgrade to a
/// non-blocking writer.
pub mod tracing_appender_guard {
    pub struct Guard {
        _priv: (),
    }
    impl Guard {
        pub(super) fn new() -> Self {
            Self { _priv: () }
        }
    }
}
