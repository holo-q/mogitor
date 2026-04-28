//! Aggregated diff against HEAD (or against the index, depending on emitter).

use serde::{Deserialize, Serialize};

#[derive(Default, Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffStat {
    pub files: u32,
    pub insertions: u32,
    pub deletions: u32,
}

impl DiffStat {
    pub fn is_clean(self) -> bool {
        self.files == 0 && self.insertions == 0 && self.deletions == 0
    }

    pub fn churn(self) -> u32 {
        self.insertions.saturating_add(self.deletions)
    }
}
