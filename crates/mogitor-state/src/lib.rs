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

#![forbid(unsafe_code)]

// TODO(state): AppCore, Worktree, Repo, ProjectionDelta, apply()
