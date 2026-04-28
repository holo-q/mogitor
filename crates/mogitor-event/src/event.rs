//! The wire-format envelope.

use mogitor_domain::{Wall, WtId};
use serde::{Deserialize, Serialize};
use time::serde::rfc3339;

use crate::kind::EventKind;

/// Current on-disk schema version. Bump when [`EventKind`] gains a non-additive change.
pub const SCHEMA_VERSION: u8 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Schema version. Stamped on every record so heterogeneous logs replay correctly.
    #[serde(default = "default_schema_version")]
    pub v: u8,

    /// Wall-clock UTC the event was observed.
    #[serde(with = "rfc3339")]
    pub at: Wall,

    /// Worktree this event pertains to.
    pub wt: WtId,

    /// What happened.
    pub kind: EventKind,
}

impl Event {
    pub fn new(at: Wall, wt: WtId, kind: EventKind) -> Self {
        Self { v: SCHEMA_VERSION, at, wt, kind }
    }
}

fn default_schema_version() -> u8 {
    SCHEMA_VERSION
}
