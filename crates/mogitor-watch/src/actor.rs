//! `WatcherActor` — one task tree per worktree.
//!
//! Composition (ARCHITECTURE.md §7 topology):
//!   1. Snapshot prologue ([`crate::snapshot::compose`]) — synthetic events
//!      reflecting the current git state.
//!   2. Tier-1 watcher ([`crate::tier1::spawn`]) — gitdir + common_dir.
//!   3. Tier-2 watcher ([`crate::tier2::spawn`]) — working tree (optional).
//!
//! The actor returns when *both* tier tasks have shut down, which happens
//! when the supervisor's `cancel` token is tripped or the worktree is
//! forgotten (the supervisor cancels its child token).

use std::time::Duration;

use mogitor_event::Event;
use mogitor_git::BoundedClient;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::discovery::ResolvedWorktree;
use crate::error::Error;
use crate::opts::Tier2Mode;
use crate::snapshot;
use crate::tier1;
use crate::tier2;

pub struct WatcherActor {
    pub git: BoundedClient,
    pub wt: ResolvedWorktree,
    pub tier2: Tier2Mode,
    pub per_wt_budget: u32,
    pub debounce: Duration,
}

impl WatcherActor {
    /// Drive the actor. Cancels cleanly on `cancel`. Errors are returned only
    /// when the snapshot prologue itself fails — live-watch errors are
    /// best-effort and surface as `WatchDegraded` events on the bus.
    pub async fn run(
        self,
        tx: broadcast::Sender<Event>,
        cancel: CancellationToken,
    ) -> Result<(), Error> {
        // 1. Snapshot prologue. Emit synchronously so subsequent live deltas
        //    truly come *after* — broadcast preserves send order.
        match snapshot::compose(&self.git, self.wt.wt, &self.wt.cwd, &self.wt.gitdir, self.wt.is_bare).await {
            Ok(events) => {
                for ev in events {
                    let _ = tx.send(ev);
                }
            }
            Err(e) => {
                warn!(target: "mogitor::watch::actor",
                     wt = %self.wt.wt, error = %e, "prologue failed");
                return Err(e);
            }
        }

        // 2 + 3. Spawn tier1 + tier2 watchers under a shared child token so
        //        they shut down together when this actor is cancelled.
        let child = cancel.child_token();
        debug!(target: "mogitor::watch::actor",
              wt = %self.wt.wt, gitdir = ?self.wt.gitdir, cwd = ?self.wt.cwd,
              "spawning tier1 + tier2 child watchers");
        let t1 = tier1::spawn(
            self.git.clone(),
            self.wt.clone(),
            tx.clone(),
            self.debounce,
            child.clone(),
        );
        let t2 = tier2::spawn(
            self.wt.clone(),
            tx.clone(),
            self.tier2,
            self.per_wt_budget,
            self.debounce,
            child.clone(),
        );

        cancel.cancelled().await;
        debug!(target: "mogitor::watch::actor", wt = %self.wt.wt, "actor cancelled");

        // Child tasks honour the same cancellation; just await them so the
        // caller knows we've fully drained.
        let _ = tokio::join!(t1, t2);
        Ok(())
    }
}
