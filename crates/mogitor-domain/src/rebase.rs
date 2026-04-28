//! Aggregated state of any in-progress merge / rebase / cherry-pick / revert / bisect.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RebaseState {
    #[default]
    None,
    Rebasing { onto: Option<String>, step: u32, total: u32 },
    Merging,
    CherryPicking,
    Reverting,
    Bisecting,
}
