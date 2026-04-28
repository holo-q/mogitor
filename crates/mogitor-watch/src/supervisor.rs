//! Private supervisor: ties Discovery, WatcherActors, and ProcScan together.
//!
//! This module is not re-exported. Callers go through [`crate::Watch::run`].
//!
//! Structure:
//! - One Discovery task running in the background, feeding resolved worktrees.
//! - One [`crate::actor::WatcherActor`] task per resolved worktree, with its
//!   own cancellation child of the supervisor's root.
//! - One ProcScan task observing /proc.
//!
//! Shutdown: trip the supervisor's root token; every child observes the
//! cancellation and drains. The supervisor awaits all join handles before
//! returning so the caller knows the whole tree is gone.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use mogitor_domain::WtId;
use mogitor_event::Event;
use mogitor_git::BoundedClient;
use tokio::sync::{broadcast, Mutex};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::actor::WatcherActor;
use crate::discovery::{Discovery, ResolvedWorktree};
use crate::error::Error;
use crate::opts::WatchOpts;
use crate::proc_scan;

pub(crate) async fn run(
    git: BoundedClient,
    opts: WatchOpts,
    tx: broadcast::Sender<Event>,
    cancel: CancellationToken,
) -> Result<(), Error> {
    // `seen` maps WtId -> canonical toplevel (or gitdir for bare). Discovery
    // uses the path values to prune already-known subtrees on re-scan.
    let seen = Arc::new(Mutex::new(HashMap::<WtId, PathBuf>::new()));
    let proc_index = Arc::new(Mutex::new(proc_scan::WorktreeIndex::default()));

    // ProcScan task.
    let proc_handle = proc_scan::spawn(
        proc_index.clone(),
        tx.clone(),
        opts.proc_scan_interval,
        cancel.child_token(),
    );

    // Per-worktree actor handles, keyed by `WtId` so the Discovery callback
    // can avoid double-spawning if the same wt appears twice in one scan
    // (defence in depth — Discovery already de-dupes via `seen`).
    let actors: Arc<Mutex<HashMap<WtId, JoinHandle<()>>>> = Arc::new(Mutex::new(HashMap::new()));

    // Drive Discovery in a separate task so that we can also drive proc_scan
    // and let the supervisor's root cancellation propagate uniformly.
    let discovery = Discovery {
        git: git.clone(),
        roots: opts.roots.clone(),
        seen: seen.clone(),
    };
    let actors_for_cb = actors.clone();
    let proc_index_for_cb = proc_index.clone();
    let git_for_cb = git.clone();
    let tx_for_cb = tx.clone();
    let cancel_for_cb = cancel.clone();
    let opts_for_cb = opts.clone();

    let on_resolved = move |r: ResolvedWorktree| {
        // Update proc-scan's lookup index synchronously through a blocking
        // mutex acquire — the lookup is hot, but writes are rare. We do not
        // want the closure to be `async` because Discovery::run iterates
        // synchronously between its scan ticks.
        if let Some(top) = r.toplevel.clone() {
            let proc_index = proc_index_for_cb.clone();
            let wt = r.wt;
            tokio::spawn(async move {
                proc_index.lock().await.insert(top, wt);
            });
        }

        // Spawn one actor per worktree.
        let actor = WatcherActor {
            git: git_for_cb.clone(),
            wt: r,
            tier2: opts_for_cb.tier2,
            per_wt_budget: opts_for_cb.per_worktree_max_watches,
            debounce: opts_for_cb.debounce,
        };
        let tx = tx_for_cb.clone();
        let child = cancel_for_cb.child_token();
        let actors = actors_for_cb.clone();
        let wt_id = actor.wt.wt;
        let h = tokio::spawn(async move {
            if let Err(e) = actor.run(tx, child).await {
                warn!(target: "mogitor::watch::supervisor",
                     wt = %wt_id, error = %e, "actor exited with error");
            }
        });
        // Stash the handle for later draining.
        tokio::spawn(async move {
            actors.lock().await.insert(wt_id, h);
        });
    };

    let discovery_cancel = cancel.child_token();
    let discovery_tx = tx.clone();
    let discovery_handle = tokio::spawn(async move {
        discovery.run(discovery_tx, discovery_cancel, on_resolved).await;
    });

    cancel.cancelled().await;
    debug!(target: "mogitor::watch::supervisor", "supervisor cancellation observed");

    // Drain.
    let _ = discovery_handle.await;
    let mut actors = actors.lock().await;
    for (_, h) in actors.drain() {
        let _ = h.await;
    }
    let _ = proc_handle.await;

    Ok(())
}
