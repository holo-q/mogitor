//! `mogitor-git` — typed shell-git client.
//!
//! # Single responsibility
//! Invoke `git` (the CLI), parse its output, return [`mogitor_domain`] types
//! plus a few git-shaped views ([`RevParseTriplet`], [`StatusOutput`],
//! [`WorktreeListItem`], [`HeadInfo`]) that the watch-layer composer lifts
//! into [`mogitor_event::EventKind`] facts.
//!
//! Two-layer split:
//! - [`parse`] — pure functions on `&str`. Fixture-tested. No I/O.
//! - [`client`] — async invocation. Wraps `parse`. Always uses
//!   `--no-optional-locks`. Always under a per-call timeout.
//! - [`bounded`] — concurrency wrapper: per-cwd mutex + global semaphore.
//!   Direct [`client::Client`] use outside [`bounded::BoundedClient`] is
//!   a contract violation.
//!
//! # Forbidden inside
//! - knowledge of `mogitor_event::Event` or `AppCore` (this crate is below
//!   them in the DAG)
//! - terminal libraries
//! - the `git2` C-libgit2 binding (we shell out)
//!
//! # Non-negotiables (from ARCHITECTURE.md §9)
//! - All invocations include `--no-optional-locks` to avoid feedback loops
//!   with the watcher (built into a private helper so it cannot be forgotten).
//! - All invocations carry a per-call timeout (also enforced by the helper).
//! - `LANG=C LC_ALL=C` for deterministic output.
//! - `cwd` is verified to exist before spawning git.

#![forbid(unsafe_code)]

pub mod bounded;
pub mod client;
pub mod error;
pub mod parse;
pub mod types;

pub use bounded::BoundedClient;
pub use client::Client;
pub use error::{Error, ParseError};
pub use types::{HeadInfo, RevParseTriplet, StatusOutput, WorktreeListItem};
