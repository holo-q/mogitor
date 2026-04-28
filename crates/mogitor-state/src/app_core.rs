//! `AppCore` — the projected state.
//!
//! ARCHITECTURE.md §3 abstraction #5: `AppCore` is the projection. `apply` is
//! the only mutator. Each consumer of the event bus owns its own `AppCore`;
//! there is no central state actor.
//!
//! # Heat-weighting policy (per ARCHITECTURE.md §Ranking)
//! See [`signal_for`] for the per-event-kind weights. State-changes that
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
                let sig = signal_for(&e.kind);
                self.with_wt(wt, mono, wall, sig, |w| {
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
                let sig = signal_for(&e.kind);
                self.with_wt(wt, mono, wall, sig, |_w| {})
            }

            EventKind::DiffStatChanged { stat } => {
                let sig = signal_for(&e.kind);
                self.with_wt(wt, mono, wall, sig, |w| {
                    w.diff_stat = *stat;
                })
            }

            EventKind::UpstreamCounted { upstream } => {
                let sig = signal_for(&e.kind);
                self.with_wt(wt, mono, wall, sig, |w| {
                    w.upstream = *upstream;
                })
            }

            EventKind::LockChanged { lock, held } => {
                let sig = signal_for(&e.kind);
                let lock = lock.clone();
                let held = *held;
                self.with_wt(wt, mono, wall, sig, |w| {
                    if held {
                        w.lock_held(lock);
                    } else {
                        w.lock_released(&lock);
                    }
                })
            }

            EventKind::ConflictChanged { files } => {
                let sig = signal_for(&e.kind);
                let files = files.clone();
                self.with_wt(wt, mono, wall, sig, |w| {
                    w.conflict = files;
                })
            }

            EventKind::RebaseChanged { state } => {
                let sig = signal_for(&e.kind);
                let state = state.clone();
                self.with_wt(wt, mono, wall, sig, |w| {
                    w.rebase = state;
                })
            }

            EventKind::WorkTreeTouched { paths } => {
                let sig = signal_for(&e.kind);
                self.with_wt(wt, mono, wall, sig, |_w| {
                    // Working-tree touches are activity, not state. We don't
                    // accumulate the path list — Tier-2 emits debounced
                    // batches and storing them would be unbounded.
                    let _ = paths;
                })
            }

            EventKind::WatchDegraded { reason } => {
                let sig = signal_for(&e.kind);
                let reason = reason.clone();
                self.with_wt(wt, mono, wall, sig, |w| {
                    w.watch_degraded = Some(reason);
                })
            }

            EventKind::ProcessAttached { attach } => {
                let sig = signal_for(&e.kind);
                let attach = attach.clone();
                self.with_wt(wt, mono, wall, sig, |w| {
                    w.proc_upsert(attach);
                })
            }

            EventKind::ProcessDetached { pid } => {
                let sig = signal_for(&e.kind);
                let pid = *pid;
                self.with_wt(wt, mono, wall, sig, |w| {
                    w.proc_remove(pid);
                })
            }

            EventKind::ProcessUpdated { attach } => {
                let sig = signal_for(&e.kind);
                let attach = attach.clone();
                self.with_wt(wt, mono, wall, sig, |w| {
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
        sig: ActivitySignal,
        mutate: impl FnOnce(&mut Worktree),
    ) -> ProjectionDelta {
        let Some(w) = self.worktrees.get_mut(&wt) else {
            return ProjectionDelta::Noop;
        };
        w.record_activity(sig.weight, sig.activity, mono, wall);
        mutate(w);
        ProjectionDelta::Updated(wt)
    }
}

/// Two orthogonal signals computed per [`EventKind`].
///
/// - `weight` feeds the long-window heat used for **ranking**. Reserved for
///   canonical git activity (commits, staging, locks, conflicts, rebase) —
///   things the user actually did. Empirically, `WorkTreeTouched` and
///   `ProcessAttached` fire 100× more often than commits in any real session
///   (LSP indexers, build subprocesses, cargo workers …); folding them into
///   ranking heat made noisy repos drown out the active ones.
///
/// - `activity` updates `last_event_at` / `last_event_wall` (the flash-pulse
///   timestamp) and ticks the sparkline. Set whenever something visibly
///   happened to the row — including touches and process attachments — so
///   the live UI feels responsive, even when the event contributes 0 weight.
///
/// Reconciliation events (current-state snapshots, not "something happened")
/// leave both axes at 0 / false: they only update the payload field.
#[derive(Copy, Clone, Debug)]
struct ActivitySignal {
    weight: f64,
    activity: bool,
}

fn signal_for(kind: &EventKind) -> ActivitySignal {
    match kind {
        // ── canonical user activity (drives ranking + flash) ──────────────
        EventKind::HeadMoved { .. } => ActivitySignal { weight: 100.0, activity: true },
        EventKind::IndexChanged => ActivitySignal { weight: 30.0, activity: true },
        EventKind::LockChanged { held: true, .. } => {
            ActivitySignal { weight: 20.0, activity: true }
        }
        EventKind::LockChanged { held: false, .. } => {
            ActivitySignal { weight: 0.0, activity: true }
        }
        EventKind::ConflictChanged { .. } => ActivitySignal { weight: 10.0, activity: true },
        EventKind::RebaseChanged { .. } => ActivitySignal { weight: 10.0, activity: true },

        // ── live edit / process noise: visible (flash + sparkline) but
        //    intentionally weight=0 so they never dominate ranking heat ───
        EventKind::WorkTreeTouched { .. } => ActivitySignal { weight: 0.0, activity: true },
        EventKind::ProcessAttached { .. } => ActivitySignal { weight: 0.0, activity: true },
        EventKind::ProcessUpdated { .. } => ActivitySignal { weight: 0.0, activity: true },

        // ── reconciliation: not "something happened", just current state ──
        EventKind::DiffStatChanged { .. }
        | EventKind::UpstreamCounted { .. }
        | EventKind::WatchDegraded { .. }
        | EventKind::ProcessDetached { .. }
        | EventKind::WorktreeDiscovered { .. }
        | EventKind::WorktreeForgotten
        | EventKind::Tick => ActivitySignal { weight: 0.0, activity: false },
    }
}
