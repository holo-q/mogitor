//! `mogitor-store` — JSONL record + replay.
//!
//! # Single responsibility
//! Persist [`mogitor_event::Event`]s to a JSONL log and read them back. That's it.
//!
//! # Forbidden inside
//! - watch / discovery (lives in `mogitor-watch`)
//! - terminal libraries
//! - `AppCore` projection (lives in `mogitor-state`)
//!
//! # Format
//! Newline-delimited JSON. One [`Event`] per line. The envelope is the `Event`
//! itself — its `v` field carries the schema version. See ARCHITECTURE.md §9.4.
//!
//! # Guarantees
//! - Writer flushes after each line (durability over throughput; an agent crash
//!   should not lose the trace prefix).
//! - Reader skips blank lines and surfaces parse errors with line numbers.
//! - Replay is independent of the writer's schema version — bumps require a shim.

#![forbid(unsafe_code)]

mod error;
mod recorder;
mod replayer;

pub use error::Error;
pub use recorder::Recorder;
pub use replayer::Replayer;
