//! `mogitor-tui` — ratatui shell, view (pure), input → [`Action`], side-effect [`Command`]s.
//!
//! # Single responsibility
//! Render `AppCore` + `UiState`; translate keystrokes into [`Action`]s; emit [`Command`]s
//! when the user requests a side effect (open lazygit, jump to tmux pane, etc.).
//!
//! # Boundary invariant
//! - **Events** = world facts (consumed read-only from `mogitor-event`). Not produced here.
//! - **Actions** = ephemeral user intents. Live and die in this crate's UiState.
//! - **Commands** = side effects requested by the UI; *executed by `mogitor-bin`*.
//!
//! # Forbidden inside
//! - calling `git` (use `mogitor-git`)
//! - reading or writing JSONL (use `mogitor-store`)
//! - inspecting the filesystem
//! - spawning processes (emit a [`Command`] instead)

#![forbid(unsafe_code)]

// TODO(tui/app): UiState, AppState wrapper
// TODO(tui/action): Action enum (cursor, sort, filter, pin, mode, replay seek)
// TODO(tui/command): Command enum (OpenLazygit, JumpToTmuxPane, OpenEditor, Quit)
// TODO(tui/input): crossterm event -> Action
// TODO(tui/view): leaderboard, diff, ticker, footer panes; pure functions
