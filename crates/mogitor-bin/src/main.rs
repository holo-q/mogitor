//! `mogitor` — composition root.
//!
//! # Single responsibility
//! Wire the other crates together. Parse CLI. Load config. Spawn tasks. Dispatch [`Command`]s.
//!
//! # Forbidden inside
//! - new domain logic — bin is glue only
//! - re-implementations of anything in `mogitor-git`, `mogitor-watch`, `mogitor-store`
//!
//! [`Command`]: mogitor_tui::Command (TODO once exported)

#![forbid(unsafe_code)]

fn main() -> anyhow::Result<()> {
    // TODO(bin): clap CLI (live | replay | analyze | headless)
    // TODO(bin): config load (~/.config/mogitor/config.toml)
    // TODO(bin): spawn EventSource (Watchers or Replayer)
    // TODO(bin): spawn Recorder (unless replay-only)
    // TODO(bin): spawn TuiTask (unless headless)
    // TODO(bin): dispatch Commands from TUI -> std::process::Command
    eprintln!("mogitor: scaffolding only — wave 1 not yet wired");
    Ok(())
}
