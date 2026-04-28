//! Mode dispatchers — one module per row of ARCHITECTURE.md §11.
//!
//! Each mode picks a different combination of:
//! - **Producer**: [`mogitor_watch::Watch`] (live world) vs
//!   [`mogitor_store::Replayer`] (jsonl).
//! - **Consumers**: [`mogitor_store::Recorder`], [`crate::tui_task`], or
//!   neither.
//!
//! All modes share the same shutdown bus: a single [`tokio_util::sync::CancellationToken`]
//! threaded into every spawned task. The producer and each consumer cooperate
//! on shutdown — none of them calls `std::process::exit`.

pub mod analyze;
pub mod headless;
pub mod list;
pub mod live;
pub mod replay;
