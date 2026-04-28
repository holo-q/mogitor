//! What changed in `AppCore` after a single `apply(&Event)` call.
//!
//! Consumers (TUI selection logic, metrics fan-out) use this to decide whether
//! to re-render or re-rank without diffing the full state.
//!
//! `Forgotten` is reported in addition to `Removed` only when the worktree was
//! actually present prior to the `WorktreeForgotten` event; a forget for an
//! unknown worktree returns `Noop`.

use mogitor_domain::{RepoId, WtId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectionDelta {
    /// A worktree was newly inserted by `WorktreeDiscovered`.
    Added(WtId),
    /// A worktree was removed (kept distinct from `Forgotten` for callers that
    /// want to differentiate explicit forget vs. eviction; today they coincide).
    Removed(WtId),
    /// A worktree's projected fields changed (head, diff stat, locks, etc.).
    Updated(WtId),
    /// Specifically a `WorktreeForgotten` for a worktree that existed.
    Forgotten(WtId),
    /// Repo aggregate was created or had its membership changed.
    RepoTouched(RepoId),
    /// The event was accepted but resulted in no observable state change
    /// (e.g. `Tick`, or a forget on an unknown worktree).
    Noop,
}
