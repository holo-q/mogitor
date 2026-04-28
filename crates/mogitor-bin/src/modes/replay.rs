//! Replay mode: Replayer + TUI, no Recorder.
//!
//! The replayer becomes the producer; otherwise the wiring is identical to
//! live mode (broadcast bus, TUI consumer, command dispatcher). Tier-2
//! watcher and recorder are absent — non-negotiable #5 says replay must work
//! without git access.
//!
//! # Pacing
//!
//! V1 replays "as fast as possible" — each event is shoved onto the bus the
//! moment the replayer yields it. Wall-clock pacing (replay at the timestamps
//! the events originally landed) is a future feature; the `Action::SeekReplay`
//! handler in `mogitor-tui` already stashes the target time on `UiState` for
//! when that lands.

use std::path::PathBuf;

use anyhow::Result;
use mogitor_event::Event;
use mogitor_store::Replayer;
use mogitor_tui::Command;
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

use crate::cmd_dispatch;
use crate::tui_task;

pub struct ReplayOpts {
    pub log: PathBuf,
}

pub async fn run(opts: ReplayOpts, cancel: CancellationToken) -> Result<()> {
    tracing::info!(log = %opts.log.display(), "starting replay mode");

    let (etx, _) = broadcast::channel::<Event>(4096);
    let (ctx, crx) = mpsc::channel::<Command>(64);

    // Replayer: read jsonl line-by-line and forward to the bus. Closes the
    // bus when EOF is reached (the broadcast channel doesn't have a "close"
    // semantic per se, but dropping the original Sender does — we keep
    // a clone alive in TuiTask via subscribe(), so receivers see Closed
    // when both this task and the TUI exit).
    let etx_r = etx.clone();
    let cancel_r = cancel.clone();
    let log_path = opts.log.clone();
    let replay_handle = tokio::spawn(async move {
        match Replayer::open(&log_path).await {
            Ok(mut r) => {
                loop {
                    if cancel_r.is_cancelled() {
                        break;
                    }
                    match r.next().await {
                        Ok(Some(e)) => {
                            if etx_r.send(e).is_err() {
                                // No receivers: TUI exited before EOF.
                                break;
                            }
                        }
                        Ok(None) => {
                            tracing::info!("replayer reached EOF");
                            break;
                        }
                        Err(e) => {
                            tracing::error!(error = %e, "replayer error");
                            break;
                        }
                    }
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "failed to open replay log");
            }
        }
    });

    let cancel_d = cancel.clone();
    let cmd_handle = tokio::spawn(cmd_dispatch::run(crx, cancel_d));

    let erx_tui = etx.subscribe();
    // Replay mode has no scan roots — display falls back to absolute paths
    // recorded in the JSONL.
    let res = tui_task::run(erx_tui, ctx, cancel.clone(), Vec::new()).await;

    cancel.cancel();
    let _ = replay_handle.await;
    let _ = cmd_handle.await;

    res
}
