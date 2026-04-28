//! Closed enum of every fact mogitor records.
//!
//! Adding a variant is **additive** and does not require a schema bump (older
//! readers will fail to deserialize unknown variants, which is the desired
//! behaviour — they should be upgraded). Renaming or restructuring a variant
//! is a breaking change and must bump [`crate::SCHEMA_VERSION`].

use std::path::PathBuf;

use mogitor_domain::{
    DiffStat, LockKind, ProcAttach, RebaseState, RepoId, Sha, Upstream, WatchDegradeReason,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum EventKind {
    // ── lifecycle ────────────────────────────────────────────────────────
    /// A new worktree has been discovered (or has just appeared on disk).
    /// Emitted by Discovery and as the first event of a watcher's snapshot prologue.
    WorktreeDiscovered {
        repo: RepoId,
        toplevel: Option<PathBuf>,
        gitdir: PathBuf,
        common_dir: PathBuf,
        is_bare: bool,
        is_linked: bool,
    },
    /// A previously-tracked worktree has gone away (deleted, pruned, unlinked).
    WorktreeForgotten,

    // ── git facts ────────────────────────────────────────────────────────
    HeadMoved {
        sha: Sha,
        branch: Option<String>,
        summary: String,
        author: String,
    },
    IndexChanged,
    DiffStatChanged {
        stat: DiffStat,
    },
    UpstreamCounted {
        upstream: Upstream,
    },
    LockChanged {
        lock: LockKind,
        held: bool,
    },
    ConflictChanged {
        files: Vec<PathBuf>,
    },
    RebaseChanged {
        state: RebaseState,
    },

    // ── working-tree edits (Tier 2) ──────────────────────────────────────
    /// A debounced batch of files touched in the working tree.
    WorkTreeTouched {
        paths: Vec<PathBuf>,
    },
    /// Tier 2 had to degrade or skip; payload explains why.
    WatchDegraded {
        reason: WatchDegradeReason,
    },

    // ── ambient (process attribution) ────────────────────────────────────
    ProcessAttached {
        attach: ProcAttach,
    },
    ProcessDetached {
        pid: u32,
    },
    /// Update an existing attachment (e.g. agent hint refined after env probe).
    ProcessUpdated {
        attach: ProcAttach,
    },

    // ── replayer-only ────────────────────────────────────────────────────
    /// Synthetic time advance for replay scrubbing. Never emitted live.
    Tick,
}

#[cfg(test)]
mod tests {
    use super::*;
    use mogitor_domain::DiffStat;

    #[test]
    fn diff_stat_changed_round_trips() {
        let k = EventKind::DiffStatChanged {
            stat: DiffStat { files: 3, insertions: 12, deletions: 4 },
        };
        let s = serde_json::to_string(&k).unwrap();
        let back: EventKind = serde_json::from_str(&s).unwrap();
        assert_eq!(k, back);
    }

    #[test]
    fn untagged_unknown_variant_is_rejected() {
        let bad = r#"{"kind":"NopeNotReal"}"#;
        assert!(serde_json::from_str::<EventKind>(bad).is_err());
    }
}
