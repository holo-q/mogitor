//! A process that has its `cwd` inside (or under) a worktree.

use serde::{Deserialize, Serialize};

use crate::agent::AgentHint;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcAttach {
    pub pid: u32,
    pub cmdline: String,
    #[serde(default)]
    pub agent: AgentHint,
}
