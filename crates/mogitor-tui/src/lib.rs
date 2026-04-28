//! `mogitor-tui` — ratatui shell, view (pure), input → [`Action`], side-effect [`Command`]s.
//!
//! # Single responsibility
//! Render `AppCore` + `UiState`; translate keystrokes into [`Action`]s; emit [`Command`]s
//! when the user requests a side effect (open lazygit, jump to tmux pane, etc.).
//!
//! # Boundary invariant (ARCHITECTURE.md §2 / non-negotiable #6 & #8)
//! - **Events**   = world facts (consumed read-only from `mogitor-event`). Not produced here.
//! - **Actions**  = ephemeral user intents. Live and die in [`UiState::update`].
//! - **Commands** = side effects requested by the UI; *executed by `mogitor-bin`*.
//! - `Action` / `Command` never cross a serialization boundary.
//!
//! # Forbidden inside
//! - calling `git` (use `mogitor-git`)
//! - reading or writing JSONL (use `mogitor-store`)
//! - inspecting the filesystem
//! - spawning processes (emit a [`Command`] instead)
//!
//! # Public shape
//! ```text
//!  crossterm::Event ──translate──▶ Action ──UiState::update──▶ Option<Command>
//!                                              │
//!                                              ▼
//!                                       (UiState mutation)
//!
//!  AppCore + UiState ──view::frame──▶ ratatui::Frame
//! ```
//!
//! # Module map
//! - [`action`]   — [`Action`] enum (this is what `update` accepts).
//! - [`command`]  — [`Command`] enum (this is what `update` may emit).
//! - [`app`]      — [`UiState`] reducer.
//! - [`input`]    — [`crossterm::event::Event`] → [`Action`] translation.
//! - [`view`]     — pure ratatui rendering.

#![forbid(unsafe_code)]

pub mod action;
pub mod app;
pub mod command;
pub mod input;
pub mod view;

pub use action::Action;
pub use app::{FocusedPane, Mode, SortMode, UiState};
pub use command::Command;
