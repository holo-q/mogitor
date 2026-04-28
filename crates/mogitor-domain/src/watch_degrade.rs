//! Reasons the Tier-2 (working-tree) watcher had to degrade or skip a worktree.
//!
//! Per ARCHITECTURE.md non-negotiable #10, watching is budgeted and degrades
//! gracefully. The UI uses the reason to explain why a row is colder than expected.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WatchDegradeReason {
    /// More watch slots requested than the configured budget allows.
    BudgetExceeded { observed: u32, budget: u32 },
    /// `inotify` (or platform equivalent) refused or failed.
    InotifyFailure(String),
    /// User config explicitly disabled Tier-2 for this worktree.
    IgnoredByConfig,
    /// Bare repo: no working tree to watch.
    BareRepo,
}
