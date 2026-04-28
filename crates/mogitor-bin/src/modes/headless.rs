//! Headless mode: Watch + Recorder, no TUI.
//!
//! Sidecar logger. Useful for long-running agent ensembles where you want a
//! durable JSONL trace without holding a terminal open. The recorder runs
//! inline on this task — no need for a separate TUI consumer or a command
//! dispatcher. Shutdown is via SIGINT / SIGTERM (handled in
//! [`crate::signals`]).

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use mogitor_event::Event;
use mogitor_store::Recorder;
use mogitor_watch::{Tier2Mode, Watch, WatchOpts};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

pub struct HeadlessOpts {
    pub roots: Vec<PathBuf>,
    pub record_path: PathBuf,
    pub tier2: Tier2Mode,
    pub git_call_timeout: Duration,
    pub git_global_concurrency: usize,
}

pub async fn run(opts: HeadlessOpts, cancel: CancellationToken) -> Result<()> {
    tracing::info!(
        roots = ?opts.roots,
        record_path = %opts.record_path.display(),
        tier2 = ?opts.tier2,
        "starting headless mode"
    );

    let (etx, _) = broadcast::channel::<Event>(4096);

    // Recorder: same passthrough as live mode. No reason to share code yet —
    // the symmetry is shallow and pulling it out would obscure the simple
    // shape of each mode.
    let mut rec = Recorder::open(&opts.record_path).await?;
    let mut erx = etx.subscribe();
    let cancel_r = cancel.clone();
    let recorder_handle = tokio::spawn(async move {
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
                        tracing::warn!(skipped = n, "recorder lagged");
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                },
            }
        }
    });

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

    // Headless has no foreground task — wait for the cancel signal.
    cancel.cancelled().await;

    let _ = watch_handle.await;
    let _ = recorder_handle.await;

    Ok(())
}
