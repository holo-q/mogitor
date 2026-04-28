//! Translate Unix signals into a [`CancellationToken`] cancel.
//!
//! Per ARCHITECTURE.md §7, `CancellationToken` is the single shutdown bus —
//! discovery, watcher actors, recorder task, TUI task, and command dispatcher
//! all listen on the same root. Sending SIGINT or SIGTERM to the binary trips
//! that token; every task gracefully drains and exits.
//!
//! We deliberately do NOT install Ctrl-C handling on top of the TUI: while
//! the TUI is in raw mode, Ctrl-C is delivered as a key press (we map it to
//! `Action::Quit` in `mogitor-tui::input`), not a signal. This handler exists
//! for the headless / replay / analyze modes and as a safety net.

use anyhow::Context;
use tokio::signal::unix::{SignalKind, signal};
use tokio_util::sync::CancellationToken;

/// Spawn a task that cancels `token` on the first SIGINT or SIGTERM. Returns
/// immediately; the caller owns the token.
pub fn install(token: CancellationToken) -> anyhow::Result<()> {
    let mut sigint = signal(SignalKind::interrupt())
        .context("installing SIGINT handler")?;
    let mut sigterm = signal(SignalKind::terminate())
        .context("installing SIGTERM handler")?;

    tokio::spawn(async move {
        tokio::select! {
            _ = sigint.recv() => {
                tracing::info!("SIGINT received; tripping cancel token");
            }
            _ = sigterm.recv() => {
                tracing::info!("SIGTERM received; tripping cancel token");
            }
        }
        token.cancel();
    });

    Ok(())
}
