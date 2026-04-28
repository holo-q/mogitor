//! `mogitor-domain` — primitive shared types.
//!
//! # Single responsibility
//! Define the data types every other crate consumes. Nothing else.
//!
//! # Forbidden inside
//! - I/O of any kind (no `std::fs`, no `std::process`)
//! - `async` / `tokio`
//! - terminal libraries
//! - knowledge of [`mogitor_event::Event`] (this crate is at the root of the DAG)
//! - parsing of git output (lives in `mogitor-git`)
//!
//! # Design notes
//! - `Heat` and `Spark` are *projected state*, not events. They are not serialized
//!   to JSONL. They live here because they are reusable primitives consumed by
//!   `mogitor-state`, `mogitor-tui`, and any future analytics crate.
//! - `WtId::from_path` does **not** canonicalize. Callers must canonicalize first
//!   (canonicalization is I/O, which is banned in this crate).

#![forbid(unsafe_code)]

pub mod agent;
pub mod diff_stat;
pub mod heat;
pub mod id;
pub mod lock;
pub mod proc_attach;
pub mod rebase;
pub mod sha;
pub mod spark;
pub mod time;
pub mod upstream;
pub mod watch_degrade;

pub use agent::{AgentHint, EditorKind};
pub use diff_stat::DiffStat;
pub use heat::{Heat, TAU_SECS};
pub use id::{RepoId, WtId};
pub use lock::LockKind;
pub use proc_attach::ProcAttach;
pub use rebase::RebaseState;
pub use sha::Sha;
pub use spark::Spark;
pub use time::{Mono, Wall, now_mono, now_wall, wall_to_mono};
pub use upstream::Upstream;
pub use watch_degrade::WatchDegradeReason;
