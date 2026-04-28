//! Crate-local error type.
//!
//! `mogitor-watch` faces three failure surfaces:
//! - I/O while walking roots / canonicalising paths
//! - shelling out to git (delegated through `mogitor-git`)
//! - the `notify` watcher refusing or losing watches
//!
//! Per ARCHITECTURE.md §6 each crate has its own `thiserror` enum; cross-crate
//! conversion happens at the seam via `From`. Most inotify failures are
//! best-effort (logged + emitted as `WatchDegraded`) rather than fatal — this
//! enum covers the cases that *are* fatal, which is essentially "we can't even
//! start" (broken broadcast channel, root paths missing, …).

use std::io;
use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    /// One of the configured roots could not be opened or stat'd.
    #[error("root path not accessible: {path}: {source}")]
    BadRoot {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    /// Generic I/O failure outside the per-watcher best-effort path
    /// (e.g. canonicalising a discovered worktree's toplevel).
    #[error("io error: {0}")]
    Io(#[source] io::Error),

    /// Underlying `notify` couldn't even *construct* a watcher. This is not
    /// the same as a single watch failing — a single watch failure degrades
    /// the affected worktree only. Failing to construct any watcher at all
    /// is fatal for the run.
    #[error("notify init failed: {0}")]
    NotifyInit(#[source] notify::Error),

    /// `mogitor-git` reported an error during the snapshot prologue that the
    /// watcher could not paper over with a synthetic default.
    #[error("git client error: {0}")]
    Git(#[from] mogitor_git::Error),
}
