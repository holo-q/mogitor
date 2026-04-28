//! Aggregated state of any in-progress merge / rebase / cherry-pick / revert / bisect.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RebaseState {
    None,
    Rebasing { onto: Option<String>, step: u32, total: u32 },
    Merging,
    CherryPicking,
    Reverting,
    Bisecting,
}

impl Default for RebaseState {
    fn default() -> Self {
        RebaseState::None
    }
}
