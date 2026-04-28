//! Per-worktree projected state. The unit of the leaderboard.
//!
//! Every field here is derived from events. Nothing is canonical truth on its
//! own — replaying the JSONL log into a fresh `Worktree` must reproduce the
//! same state byte-for-byte (modulo non-deterministic `Mono` clocks, which are
//! only used for the `Heat`/`Spark` math).
//!
//! # Field choices
//! - Identity (`id`, `repo`, `gitdir`, `common_dir`, `is_bare`, `is_linked`,
//!   `toplevel`) is set on `WorktreeDiscovered` and is immutable thereafter.
//!   Re-discovery (e.g. after a process restart hits the snapshot prologue)
//!   overwrites these in place rather than allocating a fresh `Worktree`.
//! - `locks` is a `SmallVec<[LockKind; 2]>` because the realistic upper bound
//!   per worktree is index-lock + maybe HEAD-lock — two slots covers the
//!   common case without heap allocation.
//! - `procs` is `SmallVec<[ProcAttach; 2]>` — usually 0–2 attached processes
//!   (an agent + maybe a long-running test runner).
//! - `last_event_at` (`Mono`) drives decay; `last_event_wall` (`Wall`) is for
//!   display ("3s ago"). Per non-negotiable #12, never collapse the two.

use std::path::PathBuf;

use mogitor_domain::{
    DiffStat, Heat, LockKind, Mono, ProcAttach, RebaseState, RepoId, Spark, Upstream, Wall,
    WatchDegradeReason, WtId,
};
use smallvec::SmallVec;

use crate::head_info::HeadInfo;

/// Sparkline window in seconds (5 minutes of per-second activity buckets).
pub const SPARK_WINDOW_SECS: usize = 300;

/// Bundled identity payload for `Worktree::from_discovered`. Exists purely to
/// keep the constructor's signature short — clippy `too_many_arguments`
/// otherwise. Mirrors the immutable identity fields lifted off
/// `EventKind::WorktreeDiscovered`.
pub(crate) struct DiscoveredIdent {
    pub id: WtId,
    pub repo: RepoId,
    pub toplevel: Option<PathBuf>,
    pub gitdir: PathBuf,
    pub common_dir: PathBuf,
    pub is_bare: bool,
    pub is_linked: bool,
}

#[derive(Clone, Debug)]
pub struct Worktree {
    // ── identity (set on Discovered, immutable thereafter) ──────────────
    pub id: WtId,
    pub repo: RepoId,
    pub toplevel: Option<PathBuf>,
    pub gitdir: PathBuf,
    pub common_dir: PathBuf,
    pub is_bare: bool,
    pub is_linked: bool,

    // ── git facts ───────────────────────────────────────────────────────
    pub branch: Option<String>,
    pub head: Option<HeadInfo>,
    pub diff_stat: DiffStat,
    pub upstream: Upstream,
    pub locks: SmallVec<[LockKind; 2]>,
    pub conflict: Vec<PathBuf>,
    pub rebase: RebaseState,

    // ── ambient ─────────────────────────────────────────────────────────
    pub procs: SmallVec<[ProcAttach; 2]>,

    // ── derived (heat / sparkline) ──────────────────────────────────────
    pub heat: Heat,
    pub spark: Spark<SPARK_WINDOW_SECS>,

    // ── timestamps ──────────────────────────────────────────────────────
    pub last_event_at: Mono,
    pub last_event_wall: Wall,

    // ── degradation hint ────────────────────────────────────────────────
    pub watch_degraded: Option<WatchDegradeReason>,
}

impl Worktree {
    /// Build a fresh worktree from a `WorktreeDiscovered` payload.
    /// Heat/Spark start at zero; identity fields come from the event.
    pub(crate) fn from_discovered(ident: DiscoveredIdent, mono: Mono, wall: Wall) -> Self {
        Self {
            id: ident.id,
            repo: ident.repo,
            toplevel: ident.toplevel,
            gitdir: ident.gitdir,
            common_dir: ident.common_dir,
            is_bare: ident.is_bare,
            is_linked: ident.is_linked,

            branch: None,
            head: None,
            diff_stat: DiffStat::default(),
            upstream: Upstream::default(),
            locks: SmallVec::new(),
            conflict: Vec::new(),
            rebase: RebaseState::None,

            procs: SmallVec::new(),

            heat: Heat::new(mono),
            spark: Spark::new(mono),

            last_event_at: mono,
            last_event_wall: wall,

            watch_degraded: None,
        }
    }

    /// Fold an event's signals into the worktree's projected state.
    ///
    /// The two axes are deliberately decoupled:
    /// - `weight` drives `heat` (ranking). Reserved for canonical git activity
    ///   (HeadMoved, IndexChanged, locks, conflicts, rebase) so a 30-minute
    ///   editing session of `WorkTreeTouched` events doesn't outrank a
    ///   commit. Reconciliation events (DiffStatChanged, UpstreamCounted, …)
    ///   carry weight 0.
    /// - `activity` updates `last_event_at`, `last_event_wall` and ticks
    ///   `spark`. Set true for *anything that visibly happened* — including
    ///   touches and process attachments — so the flash-pulse fires and the
    ///   sparkline shows live edit-bursts, even when the event contributes
    ///   nothing to the long-window ranking heat.
    ///
    /// Reconciliation events (current-state reports rather than facts about
    /// something that just happened) leave both axes alone: they update the
    /// payload field directly via the caller's mutate closure.
    pub(crate) fn record_activity(
        &mut self,
        weight: f64,
        activity: bool,
        mono: Mono,
        wall: Wall,
    ) {
        if weight > 0.0 {
            self.heat.add(weight, mono);
        }
        if activity {
            self.spark.push(1, mono);
            self.last_event_at = mono;
            self.last_event_wall = wall;
        }
    }

    /// Insert a held lock if not already present.
    pub(crate) fn lock_held(&mut self, lock: LockKind) {
        if !self.locks.contains(&lock) {
            self.locks.push(lock);
        }
    }

    /// Remove a lock.
    pub(crate) fn lock_released(&mut self, lock: &LockKind) {
        if let Some(idx) = self.locks.iter().position(|l| l == lock) {
            self.locks.remove(idx);
        }
    }

    /// Replace or insert an attached process by pid.
    pub(crate) fn proc_upsert(&mut self, attach: ProcAttach) {
        if let Some(slot) = self.procs.iter_mut().find(|p| p.pid == attach.pid) {
            *slot = attach;
        } else {
            self.procs.push(attach);
        }
    }

    /// Drop an attached process by pid.
    pub(crate) fn proc_remove(&mut self, pid: u32) {
        if let Some(idx) = self.procs.iter().position(|p| p.pid == pid) {
            self.procs.remove(idx);
        }
    }
}
