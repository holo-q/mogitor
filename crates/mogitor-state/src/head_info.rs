//! Snapshot of the worktree's `HEAD` commit.
//!
//! Lives in `mogitor-state` rather than `mogitor-domain` because it is purely a
//! projection convenience — the wire format carries `sha`, `summary`, and
//! `author` as flat fields on `EventKind::HeadMoved`. We bundle them here so
//! consumers (TUI, metrics) can pass a single value around.

use mogitor_domain::Sha;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadInfo {
    pub sha: Sha,
    pub summary: String,
    pub author: String,
}
