//! Side-effect executor for [`mogitor_tui::Command`]s.
//!
//! Per ARCHITECTURE.md §2: `Command`s are *requested* side effects. The TUI
//! crate is forbidden from spawning processes; that responsibility lives here.
//!
//! # v1 policy: log, don't spawn
//!
//! For the v1 wiring pass, we **log** every requested command at `info` level
//! and noop the actual spawn. The reason: properly handing the terminal off
//! to a child TUI (lazygit, $EDITOR) requires suspending mogitor's own
//! ratatui Terminal, restoring cooked mode, exec'ing the child, and then
//! reclaiming the alt-screen on return. That's terminal-handoff, and it's
//! out of scope for v1 — the goal of this milestone is to validate the
//! end-to-end topology (Watch → broadcast → consumers), not to ship full
//! side-effect handlers.
//!
//! v2 will replace each branch with a proper spawn (and, for tmux, a real
//! `tmux switch-client -t` call).
//!
//! `Quit` is the exception: we trip the global cancel token so the process
//! shuts down cleanly. The TUI task already cancels in its own loop on quit,
//! but this branch is the safety net for any race where the Command lands
//! here before the TUI exits.

use anyhow::Result;
use mogitor_tui::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Drain `cmds` and execute each one. Returns when the receiver closes (the
/// TUI dropped its sender) or when `cancel` fires.
pub async fn run(
    mut cmds: mpsc::Receiver<Command>,
    cancel: CancellationToken,
) -> Result<()> {
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                tracing::debug!("cmd_dispatch: cancelled");
                break;
            }
            maybe_cmd = cmds.recv() => {
                let Some(cmd) = maybe_cmd else {
                    tracing::debug!("cmd_dispatch: cmd channel closed");
                    break;
                };
                handle(cmd, &cancel).await;
            }
        }
    }
    Ok(())
}

async fn handle(cmd: Command, cancel: &CancellationToken) {
    match cmd {
        Command::Quit => {
            tracing::info!("Command::Quit -> tripping cancel token");
            cancel.cancel();
        }
        // v1: log-only. v2 will land terminal handoff so spawning a TUI child
        // doesn't fight mogitor's own alt-screen.
        Command::OpenLazygit { wt, toplevel } => {
            tracing::info!(
                ?wt,
                toplevel = %toplevel.display(),
                "Command::OpenLazygit (v1: noop, v2 will exec lazygit)"
            );
        }
        Command::JumpTmux { wt } => {
            // Per non-negotiable #11 process attribution is best-effort. v2
            // will check $TMUX and call `tmux switch-client -t <pane>` if a
            // pane has been associated with this worktree via ProcessAttached.
            tracing::info!(?wt, "Command::JumpTmux (v1: noop)");
        }
        Command::OpenEditor { path } => {
            tracing::info!(
                path = %path.display(),
                "Command::OpenEditor (v1: noop, v2 will exec $EDITOR)"
            );
        }
        // Command is `#[non_exhaustive]` — future variants land here. We log
        // explicitly so an unknown side-effect intent is visible in traces.
        other => {
            tracing::warn!(?other, "cmd_dispatch: unknown Command variant; ignoring");
        }
    }
}
