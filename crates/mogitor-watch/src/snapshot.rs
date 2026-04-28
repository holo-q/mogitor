//! Snapshot prologue composer.
//!
//! ARCHITECTURE.md §9 non-negotiable #5: "Watchers emit a snapshot prologue
//! before live deltas. Replay-from-jsonl produces a correct `AppCore` without
//! needing git access."
//!
//! Order of the prologue (per `WatcherActor`'s assignment):
//!   1. `WorktreeDiscovered` — emitted by [`crate::discovery`] before us.
//!   2. `HeadMoved` (synthetic — current head)
//!   3. `DiffStatChanged` (current; skipped if clean)
//!   4. `UpstreamCounted` (current; skipped if zero)
//!   5. `LockChanged { held: true }` for every lock found held
//!   6. `ConflictChanged` if non-empty
//!   7. `RebaseChanged` if not `RebaseState::None`
//!
//! "Skip variants whose value is the default for a clean repo" — replay still
//! reconstructs the right `AppCore` because `apply` initialises everything to
//! the same defaults.

use std::path::Path;

use mogitor_domain::{LockKind, RebaseState, WtId, now_wall};
use mogitor_event::{Event, EventKind};
use mogitor_git::BoundedClient;
use tracing::warn;

use crate::error::Error;

/// Compose the prologue for one worktree. `cwd` should be the canonicalised
/// toplevel for normal worktrees, or the gitdir for bare repos. `gitdir` is
/// the absolute gitdir (used for lock-file probing and `rebase_state`).
///
/// Returns the events in emission order. Errors only on unrecoverable git
/// failures; individual missing facts are logged and skipped.
pub async fn compose(
    git: &BoundedClient,
    wt: WtId,
    cwd: &Path,
    gitdir: &Path,
    is_bare: bool,
) -> Result<Vec<Event>, Error> {
    let mut events = Vec::with_capacity(6);

    // 2. HeadMoved — synthetic. Skip if the repo has no commits yet (git
    //    `log -1` will exit non-zero); that's a legitimate state, not an error.
    //
    //    Crucially: stamp this event with the *committer's* date, not
    //    `now_wall()`. Otherwise every worktree appears to have just had its
    //    HEAD updated at discovery time, and stale repos rank as if fresh.
    //    With the real commit time, `state::apply` decays the +100 head
    //    weight by the actual age of the commit before folding into Heat.
    match git.head(cwd).await {
        Ok(head) => {
            events.push(Event::new(
                head.committer_when,
                wt,
                EventKind::HeadMoved {
                    sha: head.sha,
                    branch: head.branch,
                    summary: head.summary,
                    author: head.author,
                },
            ));
        }
        Err(mogitor_git::Error::NonZero { .. }) => {
            // Empty repository — `git log -1` fails on no commits. Don't
            // emit a synthetic HeadMoved; downstream state stays at default.
            warn!(target: "mogitor::watch::snapshot",
                 ?wt, "head probe returned non-zero (likely empty repo); skipping HeadMoved");
        }
        Err(e) => return Err(e.into()),
    }

    // 3. DiffStatChanged — skip when clean (default `DiffStat`).
    //    Bare repos have no working tree, so the diff query is meaningless.
    if !is_bare {
        match git.diff_shortstat(cwd).await {
            Ok(stat) if !stat.is_clean() => {
                events.push(Event::new(
                    now_wall(),
                    wt,
                    EventKind::DiffStatChanged { stat },
                ));
            }
            Ok(_) => {}
            Err(mogitor_git::Error::NonZero { .. }) => {
                // No HEAD yet (empty repo); diff against HEAD makes no sense.
            }
            Err(e) => return Err(e.into()),
        }
    }

    // 4. UpstreamCounted — skip when zero/zero (the typical "no upstream"
    //    or "in sync" state).
    match git.upstream(cwd).await {
        Ok(upstream) if upstream.ahead != 0 || upstream.behind != 0 => {
            events.push(Event::new(
                now_wall(),
                wt,
                EventKind::UpstreamCounted { upstream },
            ));
        }
        Ok(_) => {}
        Err(e) => return Err(e.into()),
    }

    // 5. LockChanged — probe the well-known lock files in the gitdir.
    for (lock, name) in [
        (LockKind::Index, "index.lock"),
        (LockKind::Head, "HEAD.lock"),
    ] {
        if tokio::fs::try_exists(gitdir.join(name))
            .await
            .unwrap_or(false)
        {
            events.push(Event::new(
                now_wall(),
                wt,
                EventKind::LockChanged { lock, held: true },
            ));
        }
    }

    // 6. ConflictChanged — only if the porcelain status reports unmerged paths.
    //    Bare repos have no index, so skip.
    if !is_bare {
        match git.status_v2(cwd).await {
            Ok(status) if !status.conflict_files.is_empty() => {
                events.push(Event::new(
                    now_wall(),
                    wt,
                    EventKind::ConflictChanged {
                        files: status.conflict_files,
                    },
                ));
            }
            Ok(_) => {}
            Err(mogitor_git::Error::NonZero { .. }) => {
                // Empty repo: `status` may still succeed but tolerating it
                // here matches the head-probe branch above.
            }
            Err(e) => return Err(e.into()),
        }
    }

    // 7. RebaseChanged — only when not `None`.
    let rebase = git.rebase_state(gitdir).await?;
    if !matches!(rebase, RebaseState::None) {
        events.push(Event::new(
            now_wall(),
            wt,
            EventKind::RebaseChanged { state: rebase },
        ));
    }

    Ok(events)
}
