//! Clap-derive CLI surface.
//!
//! The CLI mirrors ARCHITECTURE.md §11 (Modes). One subcommand per mode plus
//! a default that dispatches to `live`. Per ARCHITECTURE.md §7, every mode is
//! just a different choice of producer (Watch vs Replayer) and consumer set
//! (Recorder, TUI, neither).
//!
//! Precedence (documented in `--help`): CLI flag > config file > built-in default.
//! Resolution lives in [`crate::config`]; this module only describes the surface.

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

/// `mogitor` — TUI dashboard ranking git worktrees by recency for monitoring
/// parallel-agent activity.
#[derive(Debug, Parser)]
#[command(
    name = "mogitor",
    version,
    about = "Trace-driven worktree leaderboard.",
    long_about = "mogitor watches git worktrees, projects activity into a heat-ranked leaderboard, \
                  and records every fact to a JSONL trace for later replay or analysis.\n\n\
                  Precedence: CLI flag > ~/.config/mogitor/config.toml > built-in defaults.",
    propagate_version = true,
)]
pub struct Cli {
    /// Path to a TOML config file. Default: `~/.config/mogitor/config.toml`
    /// (silently ignored if missing).
    #[arg(long, global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Option<Cmd>,

    /// Roots to watch when no subcommand is given (alias of `live --root …`).
    /// Repeatable. Defaults to the current working directory.
    #[arg(long = "root", value_name = "PATH", global = false)]
    pub root: Vec<PathBuf>,
}

#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Run the live dashboard (Watch + Recorder + TUI). Default mode.
    Live(LiveArgs),
    /// Replay a JSONL trace into the TUI (no recorder, no watch).
    Replay(ReplayArgs),
    /// Headless live mode: Watch + Recorder, no TUI. Sidecar logger.
    Headless(HeadlessArgs),
    /// Print every discovered worktree (full path, branch, bare/linked) and exit.
    /// No TUI, no recorder, no watchers — just discovery.
    List(ListArgs),
    /// Stub: produce a stdout report from a JSONL trace. Real impl is future work.
    Analyze(AnalyzeArgs),
}

#[derive(Debug, clap::Args)]
pub struct LiveArgs {
    /// Roots to scan for `.git` entries. Repeatable. Defaults to `cwd`.
    #[arg(long = "root", value_name = "PATH")]
    pub root: Vec<PathBuf>,

    /// Disable the JSONL recorder. By default events are appended to
    /// `~/.local/state/mogitor/swarm-YYYY-MM-DD.jsonl`.
    #[arg(long)]
    pub no_record: bool,

    /// Tier-2 (working-tree) watcher mode.
    #[arg(long, value_enum, value_name = "MODE")]
    pub tier2: Option<Tier2Cli>,
}

#[derive(Debug, clap::Args)]
pub struct ReplayArgs {
    /// Path to a JSONL log produced by `mogitor live` or `mogitor headless`.
    pub log: PathBuf,
}

#[derive(Debug, clap::Args)]
pub struct HeadlessArgs {
    /// Roots to scan for `.git` entries. Repeatable. Defaults to `cwd`.
    #[arg(long = "root", value_name = "PATH")]
    pub root: Vec<PathBuf>,

    /// Where to write the JSONL log. Required for headless (no TUI to fall back to).
    #[arg(long = "record-to", value_name = "PATH")]
    pub record_to: PathBuf,

    /// Tier-2 (working-tree) watcher mode.
    #[arg(long, value_enum, value_name = "MODE")]
    pub tier2: Option<Tier2Cli>,
}

#[derive(Debug, clap::Args)]
pub struct AnalyzeArgs {
    /// Path to a JSONL log to analyze.
    pub log: PathBuf,
}

#[derive(Debug, clap::Args)]
pub struct ListArgs {
    /// Roots to scan for `.git` entries. Repeatable. Defaults to `cwd`.
    #[arg(long = "root", value_name = "PATH")]
    pub root: Vec<PathBuf>,
}

/// CLI mirror of [`mogitor_watch::Tier2Mode`]. We don't `use` the watch enum
/// directly because `clap::ValueEnum` requires types we own — the conversion
/// hop is one line, see [`crate::config::ResolvedLive`].
///
/// `Deserialize` is implemented so the same shape is usable from
/// `~/.config/mogitor/config.toml`, with `serde(rename_all = "lowercase")`
/// matching `clap`'s default value-enum casing.
#[derive(Debug, Copy, Clone, ValueEnum, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier2Cli {
    On,
    Off,
    Auto,
}

impl Tier2Cli {
    pub fn into_watch(self) -> mogitor_watch::Tier2Mode {
        match self {
            Tier2Cli::On => mogitor_watch::Tier2Mode::On,
            Tier2Cli::Off => mogitor_watch::Tier2Mode::Off,
            Tier2Cli::Auto => mogitor_watch::Tier2Mode::Auto,
        }
    }
}
