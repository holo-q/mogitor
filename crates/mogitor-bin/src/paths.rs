//! XDG-flavoured default paths for state, logs, and config.
//!
//! Per the wiring spec:
//! - record path: `~/.local/state/mogitor/swarm-{YYYY-MM-DD}.jsonl`
//! - log path:    `~/.local/state/mogitor/mogitor.log`
//! - config path: `~/.config/mogitor/config.toml`
//!
//! We use the `dirs` crate so behaviour matches `XDG_*_HOME` overrides on
//! Linux and the platform defaults on macOS / Windows.

use std::path::PathBuf;

use time::OffsetDateTime;
use time::macros::format_description;

/// `~/.local/state/mogitor/`
pub fn state_dir() -> PathBuf {
    dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("mogitor")
}

/// `~/.config/mogitor/`
pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("mogitor")
}

/// `~/.config/mogitor/config.toml`
pub fn default_config_file() -> PathBuf {
    config_dir().join("config.toml")
}

/// `~/.local/state/mogitor/mogitor.log`
pub fn default_log_file() -> PathBuf {
    state_dir().join("mogitor.log")
}

/// `~/.local/state/mogitor/swarm-YYYY-MM-DD.jsonl`. Date is the wall date the
/// process started — long-running daemons keep writing to the same file even
/// across midnight, which is fine: the JSONL log carries `at` per event so
/// post-hoc bucketing by day is trivial.
pub fn default_record_file() -> PathBuf {
    let fmt = format_description!("[year]-[month]-[day]");
    let stamp = OffsetDateTime::now_utc()
        .format(&fmt)
        .unwrap_or_else(|_| "today".to_string());
    state_dir().join(format!("swarm-{stamp}.jsonl"))
}
