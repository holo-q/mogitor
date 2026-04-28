//! `mogitor` — composition root.
//!
//! # Single responsibility (ARCHITECTURE.md §5: bin is glue only)
//!
//! Wire the other crates together. Parse CLI. Load config. Spawn tasks.
//! Dispatch [`mogitor_tui::Command`]s. **No new domain logic.**
//!
//! # Topology (ARCHITECTURE.md §7)
//!
//! ```text
//!   producer ─Event─▶ broadcast::Sender<Event> ─┬─▶ TuiTask
//!                                               └─▶ Recorder
//!
//!   TuiTask ─Command─▶ mpsc::Sender<Command> ─▶ cmd_dispatch
//! ```
//!
//! There is no central `Arc<RwLock<AppCore>>`. Each consumer that needs full
//! state owns its own `AppCore` and projects locally. In v1 only the TUI
//! does. The Recorder is a passthrough — it writes events as they arrive
//! without holding state.
//!
//! # Modes (ARCHITECTURE.md §11)
//!
//! | Mode      | Producer | Recorder | TUI |
//! |-----------|----------|----------|-----|
//! | live      | Watch    | ✓        | ✓   |
//! | headless  | Watch    | ✓        | ✗   |
//! | replay    | Replayer | ✗        | ✓   |
//! | analyze   | Replayer | ✗        | ✗ stdout report |
//!
//! All modules live in the sibling library crate `mogitor_bin` so integration
//! tests can poke at them. The binary itself is just argument parsing and
//! dispatch.

#![forbid(unsafe_code)]

use anyhow::Result;
use clap::Parser;
use mogitor_bin::{cli, config, modes, signals, tracing_init};
use tokio_util::sync::CancellationToken;

use crate::cli::Cli;
use crate::config::{FileConfig, Resolved};

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let cfg_path = config::config_path(&cli);
    let file = FileConfig::load(&cfg_path)?;

    // Tracing must be initialized before raw-mode (otherwise log lines and
    // the alt-screen takeover would race). Keep the guard alive for the
    // process lifetime so the writer flushes on drop.
    let log_file = config::log_path(&file);
    let _trace_guard = tracing_init::init(&log_file)?;

    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let resolved = config::resolve(cli, file, cwd);

    let cancel = CancellationToken::new();
    signals::install(cancel.clone())?;

    match resolved {
        Resolved::Live(r) => {
            modes::live::run(
                modes::live::LiveOpts {
                    roots: r.roots,
                    record: r.record,
                    record_path: r.record_path,
                    tier2: r.tier2,
                    git_call_timeout: r.git_call_timeout,
                    git_global_concurrency: r.git_global_concurrency,
                },
                cancel,
            )
            .await
        }
        Resolved::Headless(r) => {
            modes::headless::run(
                modes::headless::HeadlessOpts {
                    roots: r.roots,
                    record_path: r.record_path,
                    tier2: r.tier2,
                    git_call_timeout: r.git_call_timeout,
                    git_global_concurrency: r.git_global_concurrency,
                },
                cancel,
            )
            .await
        }
        Resolved::Replay(r) => {
            modes::replay::run(modes::replay::ReplayOpts { log: r.log }, cancel).await
        }
        Resolved::Analyze(r) => modes::analyze::run(modes::analyze::AnalyzeOpts { log: r.log }).await,
        Resolved::List(r) => modes::list::run(modes::list::ListOpts {
            roots: r.roots,
            git_call_timeout: r.git_call_timeout,
            git_global_concurrency: r.git_global_concurrency,
        })
        .await,
    }
}
