//! TOML config + CLI merge.
//!
//! Precedence (matching `--help`): **CLI > config > defaults**.
//!
//! The on-disk shape is intentionally narrow: only the knobs we actually
//! consume. Adding a field is additive and never breaks an older config
//! (serde defaults).
//!
//! Resolution returns one of [`ResolvedLive`], [`ResolvedReplay`],
//! [`ResolvedHeadless`], or [`ResolvedAnalyze`] — strongly-typed bundles the
//! mode entry points can consume without re-applying precedence rules.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use serde::Deserialize;

use crate::cli::{Cli, Cmd, HeadlessArgs, ListArgs, LiveArgs, ReplayArgs, Tier2Cli};
use crate::paths;

/// Disk schema. Every field is optional so a partial config is valid.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FileConfig {
    pub roots: Vec<PathBuf>,
    pub record_path: Option<PathBuf>,
    pub log_path: Option<PathBuf>,
    pub tier2: Option<Tier2Cli>,
    pub git_call_timeout_ms: Option<u64>,
    pub git_global_concurrency: Option<usize>,
}

impl FileConfig {
    /// Load from `path` if it exists; an absent file is not an error.
    pub fn load(path: &std::path::Path) -> anyhow::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(s) => toml::from_str(&s)
                .with_context(|| format!("parsing config at {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(anyhow::Error::from(e)
                .context(format!("reading config at {}", path.display()))),
        }
    }
}

/// Strongly-typed result of CLI+config merge for the `live` mode.
pub struct ResolvedLive {
    pub roots: Vec<PathBuf>,
    pub record: bool,
    pub record_path: PathBuf,
    pub tier2: mogitor_watch::Tier2Mode,
    pub git_call_timeout: Duration,
    pub git_global_concurrency: usize,
}

pub struct ResolvedReplay {
    pub log: PathBuf,
}

pub struct ResolvedHeadless {
    pub roots: Vec<PathBuf>,
    pub record_path: PathBuf,
    pub tier2: mogitor_watch::Tier2Mode,
    pub git_call_timeout: Duration,
    pub git_global_concurrency: usize,
}

pub struct ResolvedAnalyze {
    pub log: PathBuf,
}

pub struct ResolvedList {
    pub roots: Vec<PathBuf>,
    pub git_call_timeout: Duration,
    pub git_global_concurrency: usize,
}

/// Top-level merged shape. The bin entry inspects `which` to dispatch.
pub enum Resolved {
    Live(ResolvedLive),
    Replay(ResolvedReplay),
    Headless(ResolvedHeadless),
    Analyze(ResolvedAnalyze),
    List(ResolvedList),
}

/// Path of the config file to be used.
pub fn config_path(cli: &Cli) -> PathBuf {
    cli.config
        .clone()
        .unwrap_or_else(paths::default_config_file)
}

/// Path of the log file to be used.
pub fn log_path(file: &FileConfig) -> PathBuf {
    file.log_path
        .clone()
        .unwrap_or_else(paths::default_log_file)
}

/// Apply the precedence chain CLI > config > defaults to produce a
/// mode-specific resolved bundle.
///
/// `cwd` is injected (instead of read here) so tests can drive resolution
/// deterministically.
pub fn resolve(cli: Cli, file: FileConfig, cwd: PathBuf) -> Resolved {
    let cmd = cli.command.unwrap_or(Cmd::Live(LiveArgs {
        root: cli.root,
        no_record: false,
        tier2: None,
    }));

    let git_call_timeout = Duration::from_millis(file.git_call_timeout_ms.unwrap_or(5000));
    let git_global_concurrency = file
        .git_global_concurrency
        .unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4));

    match cmd {
        Cmd::Live(args) => Resolved::Live(resolve_live(
            args,
            &file,
            cwd,
            git_call_timeout,
            git_global_concurrency,
        )),
        Cmd::Replay(args) => Resolved::Replay(resolve_replay(args)),
        Cmd::Headless(args) => Resolved::Headless(resolve_headless(
            args,
            &file,
            cwd,
            git_call_timeout,
            git_global_concurrency,
        )),
        Cmd::Analyze(args) => Resolved::Analyze(ResolvedAnalyze { log: args.log }),
        Cmd::List(args) => Resolved::List(resolve_list(
            args,
            &file,
            cwd,
            git_call_timeout,
            git_global_concurrency,
        )),
    }
}

fn resolve_list(
    args: ListArgs,
    file: &FileConfig,
    cwd: PathBuf,
    git_call_timeout: Duration,
    git_global_concurrency: usize,
) -> ResolvedList {
    let roots = pick_roots(args.root, &file.roots, cwd);
    ResolvedList {
        roots,
        git_call_timeout,
        git_global_concurrency,
    }
}

fn resolve_live(
    args: LiveArgs,
    file: &FileConfig,
    cwd: PathBuf,
    git_call_timeout: Duration,
    git_global_concurrency: usize,
) -> ResolvedLive {
    let roots = pick_roots(args.root, &file.roots, cwd);
    let record = !args.no_record;
    let record_path = file
        .record_path
        .clone()
        .unwrap_or_else(paths::default_record_file);
    let tier2 = args
        .tier2
        .or(file.tier2)
        .map(Tier2Cli::into_watch)
        .unwrap_or(mogitor_watch::Tier2Mode::Auto);
    ResolvedLive {
        roots,
        record,
        record_path,
        tier2,
        git_call_timeout,
        git_global_concurrency,
    }
}

fn resolve_headless(
    args: HeadlessArgs,
    file: &FileConfig,
    cwd: PathBuf,
    git_call_timeout: Duration,
    git_global_concurrency: usize,
) -> ResolvedHeadless {
    let roots = pick_roots(args.root, &file.roots, cwd);
    let tier2 = args
        .tier2
        .or(file.tier2)
        .map(Tier2Cli::into_watch)
        .unwrap_or(mogitor_watch::Tier2Mode::Auto);
    ResolvedHeadless {
        roots,
        record_path: args.record_to,
        tier2,
        git_call_timeout,
        git_global_concurrency,
    }
}

fn resolve_replay(args: ReplayArgs) -> ResolvedReplay {
    ResolvedReplay { log: args.log }
}

/// Three-tier precedence for the roots list. CLI wins if non-empty; otherwise
/// config; otherwise the cwd. We never silently *append* across layers — the
/// user's intent at one layer is total for that layer.
fn pick_roots(cli: Vec<PathBuf>, config: &[PathBuf], cwd: PathBuf) -> Vec<PathBuf> {
    if !cli.is_empty() {
        cli
    } else if !config.is_empty() {
        config.to_vec()
    } else {
        vec![cwd]
    }
}
