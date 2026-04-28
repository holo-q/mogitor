//! `mogitor-event` — persisted Event + EventKind only.
//!
//! # Single responsibility
//! Define the wire format for the event bus and JSONL log. Nothing else.
//!
//! # Forbidden inside
//! - logic that mutates state (lives in `mogitor-state::apply`)
//! - I/O of any kind
//! - knowledge of `Action` / `Command` (those are UI-only types in `mogitor-tui`)
//!
//! # Wire format
//! Each event carries a schema version field `v` so old logs can be replayed by
//! future binaries via a shim. JSONL line shape:
//!
//! ```json
//! {"v":1,"at":"2026-04-28T03:14:15.123456789Z","wt":"a3f1deadbeefcafe","kind":{...}}
//! ```

#![forbid(unsafe_code)]

mod event;
mod kind;

pub use event::{Event, SCHEMA_VERSION};
pub use kind::EventKind;
