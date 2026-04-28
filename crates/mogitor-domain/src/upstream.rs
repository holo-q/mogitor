//! Ahead/behind counts relative to the worktree's tracked upstream.

use serde::{Deserialize, Serialize};

#[derive(Default, Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Upstream {
    pub ahead: u32,
    pub behind: u32,
}
