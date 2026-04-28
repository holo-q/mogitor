//! `AppCore` — the projected state.
//!
//! ARCHITECTURE.md §3 abstraction #5: `AppCore` is the projection. `apply` is
//! the only mutator. Each consumer of the event bus owns its own `AppCore`;
//! there is no central state actor.
//!
//! # Heat-weighting policy (per ARCHITECTURE.md §Ranking)
//! See [`weight_for`] for the per-event-kind weights. State-changes that
//! aren't heat (diff stat, upstream, watch degraded, process churn, tick) get
//! weight 0 — they update fields but do not bump the leaderboard.
//!
//! # Recent-events ring
//! Bounded at [`RECENT_CAPACITY`] entries. Oldest events are dropped.

use std::collections::HashMap;

use mogitor_domain::{Mono, RepoId, WtId};
use mogitor_event::{Event, EventKind};

use crate::head_info::HeadInfo;
use crate::projection_delta::ProjectionDelta;
use crate::repo::Repo;
use crate::worktree::{DiscoveredIdent, Worktree};

/// Maximum number of events retained in the recent-events ring.
/// Tuned to comfortably cover an interactive TUI scrollback without making
/// `AppCore` heavy enough to stall a snapshot prologue replay.
pub const RECENT_CAPACITY: usize = 200;

#[derive(Clone, Debug, Default)]
pub struct AppCore {
    worktrees: HashMap<WtId, Worktree>,
    repos: HashMap<RepoId, Repo>,
    /// Recent events ring. We use a `Vec` with manual eviction at the front
    /// because the access pattern is "iterate newest-first for display" and
    /// the capacity is tiny — `VecDeque` would buy us nothing here, and we
    /// avoid pulling in another container surface.
    recent: Vec<Event>,
}

impl AppCore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply an event at monotonic time `mono`. Wall time comes from the
    /// event itself (`e.at`); per ARCHITECTURE.md non-negotiable #12 we never
    /// call `Instant::now()` here — `mono` is the caller's responsibility so
    /// replay is deterministic.
    pub fn apply(&mut self, e: &Event, mono: Mono) -> ProjectionDelta {
        let delta = self.dispatch(e, mono);
        self.push_recent(e.clone());
        delta
    }

    pub fn worktree(&self, id: WtId) -> Option<&Worktree> {
        self.worktrees.get(&id)
    }

    pub fn worktrees(&self) -> impl Iterator<Item = &Worktree> {
        self.worktrees.values()
    }

    pub fn repos(&self) -> impl Iterator<Item = &Repo> {
        self.repos.values()
    }

    /// Recent events, newest first.
    pub fn recent(&self) -> impl Iterator<Item = &Event> {
        self.recent.iter().rev()
    }

    // ── internals ────────────────────────────────────────────────────────

    fn push_recent(&mut self, e: Event) {
        if self.recent.len() == RECENT_CAPACITY {
            // Drop oldest. O(N) but N is bounded and tiny (200).
            self.recent.remove(0);
        }
        self.recent.push(e);
    }

    /// Big switch: route an event into the right mutation.
    /// Exhaustive match on `EventKind` — adding a variant must compile-fail
    /// here so we can't silently lose facts.
    fn dispatch(&mut self, e: &Event, mono: Mono) -> ProjectionDelta {
        let wt = e.wt;
        let wall = e.at;

        match &e.kind {
            EventKind::WorktreeDiscovered {
                repo,
                toplevel,
                gitdir,
                common_dir,
                is_bare,
                is_linked,
            } => {
                let was_present = self.worktrees.contains_key(&wt);
                let ident = DiscoveredIdent {
                    id: wt,
                    repo: *repo,
                    toplevel: toplevel.clone(),
                    gitdir: gitdir.clone(),
                    common_dir: common_dir.clone(),
                    is_bare: *is_bare,
                    is_linked: *is_linked,
                };
                let worktree = Worktree::from_discovered(ident, mono, wall);
                self.worktrees.insert(wt, worktree);

                let repo_entry = self
                    .repos
                    .entry(*repo)
                    .or_insert_with(|| Repo::new(*repo, common_dir.clone()));
                repo_entry.attach(wt);

                if was_present {
                    // Re-discovery (e.g. snapshot prologue after restart).
                    ProjectionDelta::Updated(wt)
                } else {
                    ProjectionDelta::Added(wt)
                }
            }

            EventKind::WorktreeForgotten => {
                if let Some(removed) = self.worktrees.remove(&wt) {
                    if let Some(r) = self.repos.get_mut(&removed.repo) {
                        r.detach(wt);
                        if r.worktrees.is_empty() {
                            self.repos.remove(&removed.repo);
                        }
                    }
                    ProjectionDelta::Forgotten(wt)
                } else {
                    ProjectionDelta::Noop
                }
            }

            EventKind::HeadMoved { sha, branch, summary, author } => {
                let weight = weight_for(&e.kind);
                self.with_wt(wt, mono, wall, weight, |w| {
                    w.head = Some(HeadInfo {
                        sha: sha.clone(),
                        summary: summary.clone(),
                        author: author.clone(),
                    });
                    if let Some(b) = branch {
                        w.branch = Some(b.clone());
                    }
                })
            }

            EventKind::IndexChanged => {
                let weight = weight_for(&e.kind);
                self.with_wt(wt, mono, wall, weight, |_w| {})
            }

            EventKind::DiffStatChanged { stat } => {
                let weight = weight_for(&e.kind);
                self.with_wt(wt, mono, wall, weight, |w| {
                    w.diff_stat = *stat;
                })
            }

            EventKind::UpstreamCounted { upstream } => {
                let weight = weight_for(&e.kind);
                self.with_wt(wt, mono, wall, weight, |w| {
                    w.upstream = *upstream;
                })
            }

            EventKind::LockChanged { lock, held } => {
                let weight = weight_for(&e.kind);
                let lock = lock.clone();
                let held = *held;
                self.with_wt(wt, mono, wall, weight, |w| {
                    if held {
                        w.lock_held(lock);
                    } else {
                        w.lock_released(&lock);
                    }
                })
            }

            EventKind::ConflictChanged { files } => {
                let weight = weight_for(&e.kind);
                let files = files.clone();
                self.with_wt(wt, mono, wall, weight, |w| {
                    w.conflict = files;
                })
            }

            EventKind::RebaseChanged { state } => {
                let weight = weight_for(&e.kind);
                let state = state.clone();
                self.with_wt(wt, mono, wall, weight, |w| {
                    w.rebase = state;
                })
            }

            EventKind::WorkTreeTouched { paths } => {
                let weight = weight_for(&e.kind);
                self.with_wt(wt, mono, wall, weight, |_w| {
                    // Working-tree touches are activity, not state. We don't
                    // accumulate the path list — Tier-2 emits debounced
                    // batches and storing them would be unbounded.
                    let _ = paths;
                })
            }

            EventKind::WatchDegraded { reason } => {
                let weight = weight_for(&e.kind);
                let reason = reason.clone();
                self.with_wt(wt, mono, wall, weight, |w| {
                    w.watch_degraded = Some(reason);
                })
            }

            EventKind::ProcessAttached { attach } => {
                let weight = weight_for(&e.kind);
                let attach = attach.clone();
                self.with_wt(wt, mono, wall, weight, |w| {
                    w.proc_upsert(attach);
                })
            }

            EventKind::ProcessDetached { pid } => {
                let weight = weight_for(&e.kind);
                let pid = *pid;
                self.with_wt(wt, mono, wall, weight, |w| {
                    w.proc_remove(pid);
                })
            }

            EventKind::ProcessUpdated { attach } => {
                let weight = weight_for(&e.kind);
                let attach = attach.clone();
                self.with_wt(wt, mono, wall, weight, |w| {
                    w.proc_upsert(attach);
                })
            }

            EventKind::Tick => ProjectionDelta::Noop,
        }
    }

    /// Locate the target worktree, fold activity, run `mutate`, and emit
    /// `Updated`. If the worktree isn't present (out-of-order event) emit
    /// `Noop` — we never spawn a phantom Worktree from a non-discovery event.
    fn with_wt(
        &mut self,
        wt: WtId,
        mono: Mono,
        wall: mogitor_domain::Wall,
        weight: f64,
        mutate: impl FnOnce(&mut Worktree),
    ) -> ProjectionDelta {
        let Some(w) = self.worktrees.get_mut(&wt) else {
            return ProjectionDelta::Noop;
        };
        w.record_activity(weight, mono, wall);
        mutate(w);
        ProjectionDelta::Updated(wt)
    }
}

/// Heat weight per event kind. Centralized so the policy lives in one place
/// and the table can be eyeballed against ARCHITECTURE.md §Ranking.
///
/// `WorkTreeTouched` is path-count-scaled (5 per path, capped at 50/event).
fn weight_for(kind: &EventKind) -> f64 {
    match kind {
        EventKind::HeadMoved { .. } => 100.0,
        EventKind::IndexChanged => 30.0,
        EventKind::WorkTreeTouched { paths } => {
            let raw = (paths.len() as u32).saturating_mul(5);
            raw.min(50) as f64
        }
        EventKind::LockChanged { held: true, .. } => 20.0,
        EventKind::LockChanged { held: false, .. } => 0.0,
        EventKind::ConflictChanged { .. } => 10.0,
        EventKind::RebaseChanged { .. } => 10.0,
        EventKind::ProcessAttached { .. } => 20.0,

        // pure-state-change events: not heat, but we still update fields.
        EventKind::DiffStatChanged { .. }
        | EventKind::UpstreamCounted { .. }
        | EventKind::WatchDegraded { .. }
        | EventKind::ProcessDetached { .. }
        | EventKind::ProcessUpdated { .. }
        | EventKind::WorktreeDiscovered { .. }
        | EventKind::WorktreeForgotten
        | EventKind::Tick => 0.0,
    }
}
