//! Git-specific structured outputs returned by [`crate::client::Client`].
//!
//! These types are *git-shaped*: they carry exactly what the various git
//! invocations expose, no more and no less. The composer in `mogitor-watch`
//! lifts them into [`mogitor_event::EventKind`] facts.
//!
//! Why distinct from `mogitor-domain`?
//! - Domain types (`Upstream`, `DiffStat`, `RebaseState`) are reusable, decay-free
//!   value-objects shared across the workspace and the wire format.
//! - The types in this module describe a single git-CLI call's shape — e.g.
//!   `RevParseTriplet` mirrors a four-line `git rev-parse` output verbatim.
//!   They never appear on the wire.

use std::path::PathBuf;

use mogitor_domain::Sha;

/// Output of `git rev-parse --absolute-git-dir --git-common-dir
/// --is-bare-repository --show-toplevel`.
///
/// `toplevel` is `None` for bare repositories (where `--show-toplevel` returns
/// an empty line). The four lines are emitted in the order requested.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevParseTriplet {
    pub absolute_gitdir: PathBuf,
    pub git_common_dir: PathBuf,
    pub toplevel: Option<PathBuf>,
    pub is_bare: bool,
}

/// Output of `git status --porcelain=v2 -z --branch --untracked-files=no`.
///
/// `branch` comes from the `# branch.head` header (`None` for detached HEAD,
/// represented as the literal `(detached)` token). `conflict_files` are the
/// unmerged-entry (`u`) lines. `touched_files` is the count of `1`/`2`/`?`
/// entries (a coarse "anything dirty?" signal — exact paths are not retained
/// because the watcher does not need them).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusOutput {
    pub branch: Option<String>,
    pub conflict_files: Vec<PathBuf>,
    pub touched_files: u32,
    pub has_staged: bool,
    pub has_unstaged: bool,
}

/// One paragraph from `git worktree list --porcelain`.
///
/// Each block is a sequence of `key value` (or bare-key) lines terminated by
/// a blank line. We collect into this typed view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeListItem {
    pub path: PathBuf,
    pub head: Option<Sha>,
    pub branch: Option<String>,
    pub is_bare: bool,
    pub is_locked: bool,
    pub is_detached: bool,
}

/// Output of `git log -1 --format=%H%x09%an%x09%cI%x09%s --no-color`.
///
/// `committer_when` is the actual commit time (RFC3339 / ISO-8601 strict),
/// load-bearing for ranking: the state projection uses it as the
/// `HeadMoved` event's wall time so that worktrees whose HEAD hasn't moved
/// in months get correctly-decayed heat instead of a fresh +100.
///
/// Distinct from `mogitor_state::HeadInfo` *by design*: this is the raw shape
/// of the `git log` invocation; the state crate's `HeadInfo` is the projected
/// view consumed by the UI. Branch name is paired in via a separate
/// `rev-parse --abbrev-ref HEAD` call (or `None` if detached).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadInfo {
    pub sha: Sha,
    pub branch: Option<String>,
    pub committer_when: time::OffsetDateTime,
    pub summary: String,
    pub author: String,
}
