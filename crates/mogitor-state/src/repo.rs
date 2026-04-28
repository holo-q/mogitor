//! Repo-level aggregate. Acts as a group header in the leaderboard view.
//!
//! ARCHITECTURE.md §2 mantra: "Worktree is the unit. Repos are group headers."
//! `Repo` therefore holds no per-commit fact — those live on `Worktree`.
//! The membership list is a `SmallVec<[WtId; 4]>` because the dominant case is
//! main + a couple of feature/agent worktrees.

use std::path::PathBuf;

use mogitor_domain::{RepoId, WtId};
use smallvec::SmallVec;

#[derive(Clone, Debug)]
pub struct Repo {
    pub id: RepoId,
    /// Shared `git_common_dir` (refs, objects). Stable per repo.
    pub common_dir: PathBuf,
    /// Worktrees attached to this repo. Order is insertion order.
    pub worktrees: SmallVec<[WtId; 4]>,
}

impl Repo {
    pub fn new(id: RepoId, common_dir: PathBuf) -> Self {
        Self {
            id,
            common_dir,
            worktrees: SmallVec::new(),
        }
    }

    /// Add `wt` if not already present. Returns true if newly inserted.
    pub(crate) fn attach(&mut self, wt: WtId) -> bool {
        if self.worktrees.contains(&wt) {
            return false;
        }
        self.worktrees.push(wt);
        true
    }

    /// Remove `wt` if present. Returns true if it was there.
    pub(crate) fn detach(&mut self, wt: WtId) -> bool {
        if let Some(idx) = self.worktrees.iter().position(|id| *id == wt) {
            self.worktrees.remove(idx);
            true
        } else {
            false
        }
    }
}
