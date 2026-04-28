//! `mogitor-state` — pure projection of [`mogitor_event::Event`]s into [`AppCore`].
//!
//! # Single responsibility
//! Maintain `AppCore` and `apply(&mut self, &Event)`. Nothing else.
//!
//! # Forbidden inside
//! - I/O of any kind (no `std::fs`, no `std::process`, no network)
//! - `async` / `tokio`
//! - terminal libraries (`ratatui`, `crossterm`)
//! - git invocation (use `mogitor-git`)
//! - holding a `Wall` clock; pass `now: Mono` in if needed
//!
//! # Invariants
//! - `apply` is the only mutator. No other public mutating methods.
//! - Heat / Spark are derived; never persisted as events.
//! - Each consumer owns its own `AppCore`. There is no central state actor.
//!
//! # Public API
//! - [`AppCore`] — projected world. `new()` → empty; `apply(e, mono)` folds in
//!   one event; read-only accessors for worktrees, repos, recent events.
//! - [`Worktree`] — per-worktree state with identity, git facts, locks,
//!   conflicts, rebase, attached processes, heat & sparkline, last-event time.
//! - [`Repo`] — group header tracking shared `common_dir` and member worktrees.
//! - [`HeadInfo`] — bundled `(sha, summary, author)` for the current HEAD.
//! - [`ProjectionDelta`] — what changed, so consumers can re-render or re-rank
//!   without diffing the entire `AppCore`.

#![forbid(unsafe_code)]

mod app_core;
mod head_info;
mod projection_delta;
mod repo;
mod worktree;

pub use app_core::{AppCore, RECENT_CAPACITY};
pub use head_info::HeadInfo;
pub use projection_delta::ProjectionDelta;
pub use repo::Repo;
pub use worktree::{SPARK_WINDOW_SECS, Worktree};
