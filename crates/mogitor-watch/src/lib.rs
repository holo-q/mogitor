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

// TODO(watch/discovery): walk roots, resolve worktrees, emit Discovered/Forgotten
// TODO(watch/tier1): git-dir observer (HEAD, index, locks, refs)
// TODO(watch/tier2): ignore-aware working-tree observer with budget + degrade
// TODO(watch/proc): /proc/*/cwd scan -> ProcessAttached/Detached
// TODO(watch/supervisor): spawn/reap WatcherActor tasks driven by Discovery events
