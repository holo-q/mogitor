//! `Command` — side effects requested by the UI, executed by `mogitor-bin`.
//!
//! Per ARCHITECTURE.md §2 and non-negotiable #6/#8, the TUI crate must not:
//! - call git
//! - inspect the filesystem
//! - spawn processes
//!
//! When an `Action` requires any of the above, [`crate::UiState::update`]
//! returns `Some(Command)` and the composition root drains commands off a
//! `tokio::sync::mpsc` and dispatches them.
//!
//! `Command` is **not** serialized; see ARCHITECTURE.md non-negotiable #8.

use std::path::PathBuf;

use mogitor_domain::WtId;

/// Side-effecting request from the TUI to the composition root.
/// `#[non_exhaustive]` because the verb set is expected to grow.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// User wants to exit. Bin tears down the runtime.
    Quit,

    /// Open lazygit at the selected worktree.
    /// `toplevel` is captured at action-time to avoid the executor needing to
    /// re-read `AppCore` (which it doesn't own anyway).
    OpenLazygit { wt: WtId, toplevel: PathBuf },

    /// Jump tmux focus to the pane already attached to `wt`.
    /// Best-effort per non-negotiable #11; bin may emit a status line if there
    /// is no attached process.
    JumpTmux { wt: WtId },

    /// Open `path` in the user's `$EDITOR`.
    OpenEditor { path: PathBuf },
}
