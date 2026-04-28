//! `mogitor-bin` library face.
//!
//! The composition root is normally consumed via the `mogitor` binary in
//! `main.rs`. This `lib.rs` exists so integration tests can poke at the
//! mode dispatchers without going through `cargo run` — see `tests/smoke.rs`.
//!
//! Library and binary share the exact same module tree; the binary re-imports
//! these modules directly via `mod` declarations against `src/...`. We could
//! technically have the binary depend on the library instead, but doing so
//! adds a build-graph hop without semantic benefit (the modules are private
//! glue either way). The current shape keeps the binary's `main.rs` as the
//! single composition site while still letting tests reach in.

#![forbid(unsafe_code)]

pub mod cli;
pub mod cmd_dispatch;
pub mod config;
pub mod modes;
pub mod paths;
pub mod signals;
pub mod tracing_init;
pub mod tui_task;
