//! Configuration for [`crate::Watch`].
//!
//! Defaults aim for a desktop developer with a handful of clones under
//! `~/code/`: cheap to run, generous enough to cover ordinary work without
//! degrading. Tune up `per_worktree_max_watches` for monorepos; tune down
//! `proc_scan_interval` if you're tracking high-velocity agent ensembles.

use std::path::PathBuf;
use std::time::Duration;

/// Whether to install the Tier-2 (working-tree) watcher.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Tier2Mode {
    /// Always install Tier 2 (subject to per-watcher budget). Falls back to
    /// 2 Hz mtime-walk polling when the budget is exceeded.
    On,
    /// Never install Tier 2. The Tier-2 budget never matters; no
    /// `WorkTreeTouched` events will be emitted for this run.
    Off,
    /// Install Tier 2 unless the ignore-aware path count exceeds the budget;
    /// in that case emit `WatchDegraded { BudgetExceeded {..} }` and fall
    /// back to mtime-walk polling.
    #[default]
    Auto,
}

#[derive(Clone, Debug)]
pub struct WatchOpts {
    /// Directories to walk looking for `.git` entries. Paths are canonicalised
    /// during discovery; symlinks are followed at the root level only.
    pub roots: Vec<PathBuf>,

    /// Tier-2 strategy (see [`Tier2Mode`]).
    pub tier2: Tier2Mode,

    /// Per-worktree path-count budget for Tier-2. Counts ignore-aware
    /// directory entries; when exceeded we fall back to polling.
    pub per_worktree_max_watches: u32,

    /// Soft global cap across all Tier-2 installations. The supervisor
    /// stops handing out new Tier-2 watchers once the running total would
    /// exceed this; affected worktrees emit `WatchDegraded`.
    pub global_max_watches: u32,

    /// Tier-2 batching window. inotify wakes are coalesced into one
    /// `WorkTreeTouched` per (worktree, window). Also used as the Tier-1
    /// per-(wt,query) re-query debounce — multiple writes within the
    /// window collapse into one git call.
    pub debounce: Duration,

    /// How often `/proc/*/cwd` is rescanned for process attribution.
    pub proc_scan_interval: Duration,

    /// Forwarded to [`mogitor_git::Client::new`].
    pub git_call_timeout: Duration,

    /// Forwarded to [`mogitor_git::BoundedClient::new`]. Pick `nproc`.
    pub git_global_concurrency: usize,
}

impl Default for WatchOpts {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            tier2: Tier2Mode::Auto,
            per_worktree_max_watches: 4096,
            global_max_watches: 65_536,
            debounce: Duration::from_millis(150),
            proc_scan_interval: Duration::from_secs(2),
            git_call_timeout: Duration::from_secs(5),
            git_global_concurrency: num_cpus_or(4),
        }
    }
}

/// Cheap fallback for the `git_global_concurrency` default. We deliberately
/// don't pull in `num_cpus` — the workspace dep-list is part of the contract
/// and adding a tiny crate just for this would be cargo-cult. `4` is a fine
/// default; the user can override.
fn num_cpus_or(fallback: usize) -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(fallback)
}
