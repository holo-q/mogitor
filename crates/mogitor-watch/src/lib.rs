//! `mogitor-watch` — discovery + two-tier filesystem observers + process scan.
//!
//! # Single responsibility
//! Produce [`mogitor_event::Event`]s from the live world.
//!
//! # Two-tier observer
//! - **Tier 1 — Git Observer (always on):** watches the resolved gitdir + common gitdir.
//!   Emits HEAD / index / lock / rebase / conflict / upstream facts. ~5–15 watches per worktree.
//! - **Tier 2 — Edit Observer (optional, budgeted):** ignore-aware working-tree watcher.
//!   Emits debounced [`WorkTreeTouched`] for edit-heat. Falls back to mtime-walk polling
//!   when the per-worktree watch budget is exceeded. Emits [`WatchDegraded`] when degraded.
//!
//! # Non-negotiables (from ARCHITECTURE.md)
//! - Discovery resolves: `.git` files (linked worktrees), `.git` directories (normal),
//!   bare repos. Uses `git rev-parse --absolute-git-dir --git-common-dir --show-toplevel`.
//! - Per-worktree watcher emits a *snapshot prologue* on attach (synthetic [`HeadMoved`],
//!   [`DiffStatChanged`], [`UpstreamCounted`], etc.) before live deltas. Replay-from-jsonl
//!   then produces a correct `AppCore` without git access.
//! - All git calls go through [`mogitor_git::BoundedClient`] — never a raw `Client`.
//! - Process attribution is best-effort, never load-bearing.
//!
//! # Forbidden inside
//! - terminal libraries (`ratatui`, `crossterm`)
//! - JSONL writing (use `mogitor-store`)
//! - `AppCore` projection (use `mogitor-state`)
//!
//! [`WorkTreeTouched`]: mogitor_event::EventKind::WorkTreeTouched
//! [`WatchDegraded`]: mogitor_event::EventKind::WatchDegraded
//! [`HeadMoved`]: mogitor_event::EventKind::HeadMoved
//! [`DiffStatChanged`]: mogitor_event::EventKind::DiffStatChanged
//! [`UpstreamCounted`]: mogitor_event::EventKind::UpstreamCounted

#![forbid(unsafe_code)]

pub mod actor;
pub mod discovery;
pub mod error;
pub mod opts;
pub mod proc_scan;
pub mod snapshot;
pub mod tier1;
pub mod tier2;
mod supervisor;

pub use error::Error;
pub use opts::{Tier2Mode, WatchOpts};

use mogitor_event::Event;
use mogitor_git::{BoundedClient, Client};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

/// Top-level driver. One `Watch` instance per process.
pub struct Watch {
    opts: WatchOpts,
    git: BoundedClient,
}

impl Watch {
    pub fn new(opts: WatchOpts) -> Self {
        let client = Client::new(opts.git_call_timeout);
        let git = BoundedClient::new(client, opts.git_global_concurrency);
        Self { opts, git }
    }

    /// Drive discovery, every per-worktree actor, and the proc-scan until
    /// `cancel` is tripped. Sends events on `tx`. Returns when all child
    /// tasks have shut down.
    pub async fn run(
        self,
        tx: broadcast::Sender<Event>,
        cancel: CancellationToken,
    ) -> Result<(), Error> {
        supervisor::run(self.git, self.opts, tx, cancel).await
    }
}
