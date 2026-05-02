//! `Action` — ephemeral user intent.
//!
//! Per ARCHITECTURE.md §2 and non-negotiable #8, `Action` is one of the four
//! load-bearing concepts:
//!
//! ```text
//! Events  = durable facts about the world.
//! Actions = ephemeral user intents.   <-- this file
//! Commands= requested side effects.
//! State   = projection from events.
//! ```
//!
//! An `Action` lives entirely inside this crate and dies inside `UiState::update`.
//! It is never:
//! - serialized (no `Serialize`/`Deserialize`)
//! - persisted to JSONL
//! - emitted onto the event bus
//!
//! `UiState::update` folds an `Action` into `UiState` and may return a
//! `Command` if the intent is one that requires a side effect. The conversion
//! from a raw `crossterm::event::Event` to an `Action` happens in
//! [`crate::input::translate`] — the third and only conversion point at this
//! boundary per ARCHITECTURE.md §6.

use time::OffsetDateTime;

use crate::app::{FocusedPane, Mode, SortMode};

/// User intent. `#[non_exhaustive]` because the keymap is expected to grow.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    // ── lifecycle ────────────────────────────────────────────────────────
    Quit,

    // ── cursor / scroll ──────────────────────────────────────────────────
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,

    // ── sort ─────────────────────────────────────────────────────────────
    /// Cycle to the next [`SortMode`] in declaration order.
    CycleSort,
    /// Set sort to a specific mode (e.g. via a hotkey).
    SetSort(SortMode),

    // ── filter ───────────────────────────────────────────────────────────
    /// Enter filter-edit mode (a la fzf input line). Subsequent keystrokes
    /// build [`UiState::filter_buf`].
    BeginFilter,
    /// Replace the in-progress filter buffer.
    UpdateFilter(String),
    /// Promote `filter_buf` to the active `filter` and exit edit mode.
    CommitFilter,
    /// Discard the in-progress filter buffer and exit edit mode.
    CancelFilter,

    // ── pinning ──────────────────────────────────────────────────────────
    /// Pin the currently selected worktree (it floats to the top of every sort).
    PinSelected,
    /// Unpin the currently selected worktree.
    UnpinSelected,

    // ── pane / mode ──────────────────────────────────────────────────────
    FocusPane(FocusedPane),
    ToggleDiff,
    ToggleLog,
    SetMode(Mode),

    // ── replay ───────────────────────────────────────────────────────────
    /// Seek the replayer to a wall-clock instant. Bin executes the seek;
    /// here we just stash it into [`UiState::replay_at`] for display.
    SeekReplay(OffsetDateTime),

    // ── side-effect intents (translate to [`crate::Command`]) ─────────────
    OpenSelectedInLazygit,
    JumpToSelectedTmuxPane,
    OpenSelectedInEditor,

    /// Periodic redraw / heat decay tick. Pure UI bookkeeping; never emits a
    /// command. Bin schedules these (e.g. once a second) so the heat ranking
    /// stays alive even on idle event streams.
    Tick,
}
