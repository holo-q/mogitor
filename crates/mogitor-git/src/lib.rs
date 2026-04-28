//! `mogitor-git` — typed shell-git client.
//!
//! # Single responsibility
//! Invoke `git` (the CLI), parse its output, return `mogitor-domain` types.
//!
//! Two-layer split:
//! - [`parse`] — pure functions on `&str` / `&[u8]`. Fixture-tested. No I/O.
//! - [`client`] — async invocation. Wraps `parse`.
//!
//! # Forbidden inside
//! - knowledge of [`mogitor_event::Event`] or `AppCore` (this crate is below them in the DAG)
//! - terminal libraries
//! - the `git2` C-libgit2 binding (we shell out)
//!
//! # Non-negotiables (from ARCHITECTURE.md)
//! - All invocations include `--no-optional-locks` to avoid feedback loops with the watcher.
//! - All invocations carry a per-call timeout.
//! - Concurrency bounded via [`client::bounded`]: a per-worktree mutex + a global semaphore.
//!   Direct `client::Client` usage outside `bounded` is a contract violation.

#![forbid(unsafe_code)]

pub mod parse {
    //! Pure parsers for git CLI output. No I/O.
    // TODO(git/parse): porcelain v2 status, shortstat diff, rev-list count, worktree list, rev-parse triplet
}

pub mod client {
    //! Async git invocation. Always `--no-optional-locks`, always with a timeout.
    // TODO(git/client): Client::status_v2 / diff_shortstat / rev_list_count / worktree_list / resolve / snapshot
    // TODO(git/client/bounded): per-wt mutex + global semaphore wrapper
}
