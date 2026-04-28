//! Live mode: Watch + Recorder + TUI.
//!
//! Topology (matches ARCHITECTURE.md §7 exactly):
//!
//! ```text
//!   Watch ─Event─▶ broadcast::Sender<Event> ─┬─▶ TuiTask (owns AppCore)
//!                                            └─▶ Recorder (passthrough)
//!
//!   TuiTask ─Command─▶ mpsc::Sender<Command> ─▶ cmd_dispatch
//! ```

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use mogitor_event::Event;
use mogitor_store::Recorder;
use mogitor_tui::Command;
use mogitor_watch::{Tier2Mode, Watch, WatchOpts};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

use crate::cmd_dispatch;
use crate::tui_task;

/// Bin-internal "resolved" view of the live mode's inputs. Construction is
/// done in `crate::config::resolve`; this struct intentionally has no
/// defaults — every field must be filled deliberately.
pub struct LiveOpts {
    pub roots: Vec<PathBuf>,
    pub record: bool,
    pub record_path: PathBuf,
    pub tier2: Tier2Mode,
    pub git_call_timeout: Duration,
    pub git_global_concurrency: usize,
}

pub async fn run(opts: LiveOpts, cancel: CancellationToken) -> Result<()> {
    tracing::info!(
        roots = ?opts.roots,
        record = opts.record,
        record_path = %opts.record_path.display(),
        tier2 = ?opts.tier2,
        "starting live mode"
    );

    let (etx, _) = broadcast::channel::<Event>(4096);
    let (ctx, crx) = mpsc::channel::<Command>(64);

    // Recorder (optional): passthrough that fans events from the broadcast
    // bus into the JSONL log. Owns no state; just a writer + receiver.
    let recorder_handle = if opts.record {
        let mut rec = Recorder::open(&opts.record_path).await?;
        tracing::info!(path = %opts.record_path.display(), "recorder open");
        let mut erx = etx.subscribe();
        let cancel_r = cancel.clone();
        Some(tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = cancel_r.cancelled() => break,
                    rcv = erx.recv() => match rcv {
                        Ok(e) => {
                            if let Err(err) = rec.write(&e).await {
                                tracing::error!(error = %err, "recorder write failed");
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            // Recorder lagging is bad: we're losing trace data.
                            tracing::warn!(skipped = n, "recorder lagged");
                            continue;
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                }
            }
        }))
    } else {
        None
    };

    // Watcher: producer of Events. Spawned task; takes the bus's `Sender`.
    let roots_for_view = opts.roots.clone();
    let watch_opts = WatchOpts {
        roots: opts.roots,
        tier2: opts.tier2,
        git_call_timeout: opts.git_call_timeout,
        git_global_concurrency: opts.git_global_concurrency,
        ..Default::default()
    };
    let watch = Watch::new(watch_opts);
    let cancel_w = cancel.clone();
    let etx_w = etx.clone();
    let watch_handle = tokio::spawn(async move {
        if let Err(e) = watch.run(etx_w, cancel_w).await {
            tracing::error!(error = ?e, "watch task ended with error");
        }
    });

    // Command dispatcher: drains the mpsc and executes side effects.
    let cancel_d = cancel.clone();
    let cmd_handle = tokio::spawn(cmd_dispatch::run(crx, cancel_d));

    // TUI runs on this task (foreground). Returns when the user quits or
    // the cancel token fires.
    let erx_tui = etx.subscribe();
    let res = tui_task::run(erx_tui, ctx, cancel.clone(), roots_for_view).await;

    // Cooperative shutdown.
    cancel.cancel();
    let _ = watch_handle.await;
    let _ = cmd_handle.await;
    if let Some(h) = recorder_handle {
        let _ = h.await;
    }

    res
}
