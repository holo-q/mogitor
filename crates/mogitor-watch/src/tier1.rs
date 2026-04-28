//! Tier-1 (always-on) git-dir watcher.
//!
//! ARCHITECTURE.md §8 table: Tier-1 watches the resolved gitdir + common
//! gitdir. ~5–15 watches per worktree.
//!
//! Path → query mapping (verbatim from the implementation contract):
//!
//! | Path                                                   | Trigger query                              | Emit                                                       |
//! |--------------------------------------------------------|--------------------------------------------|------------------------------------------------------------|
//! | `<gitdir>/HEAD`                                        | `client.head` + `client.upstream`          | `HeadMoved`, `UpstreamCounted`                             |
//! | `<gitdir>/logs/HEAD`                                   | `client.head`                              | `HeadMoved`                                                |
//! | `<gitdir>/index`                                       | `diff_shortstat` + `status_v2`             | `IndexChanged`, `DiffStatChanged`, `ConflictChanged?`      |
//! | `<gitdir>/index.lock` create                           | —                                          | `LockChanged { Index, true }`                              |
//! | `<gitdir>/index.lock` delete                           | `diff_shortstat`                           | `LockChanged { Index, false }`, `DiffStatChanged`          |
//! | `<gitdir>/HEAD.lock` create/delete                     | —                                          | `LockChanged { Head, ..}`                                  |
//! | `<gitdir>/MERGE_HEAD`/`rebase-merge/`/`rebase-apply/`  | `rebase_state` + `status_v2`               | `RebaseChanged`, `ConflictChanged`                         |
//! | `<common_dir>/refs/heads/*`, `packed-refs`             | `client.upstream`                          | `UpstreamCounted`                                          |
//!
//! Per-(wt, query-kind) debounce: 100ms by default (override via opts).
//! Multiple writes within the window collapse into one git call.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use mogitor_domain::{LockKind, WtId, now_wall};
use mogitor_event::{Event, EventKind};
use mogitor_git::BoundedClient;
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::{broadcast, mpsc, Mutex};
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::discovery::ResolvedWorktree;

/// One Tier-1 query bucket. Each bucket has its own debounce timer; multiple
/// raw inotify events within `debounce` re-arm the timer rather than firing.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
enum Query {
    /// Re-read HEAD info.
    Head,
    /// Re-read upstream counts.
    Upstream,
    /// Re-run `diff_shortstat` + `status_v2` for index/conflict facts.
    IndexStat,
    /// Re-run `rebase_state` + `status_v2` for in-progress operation facts.
    Rebase,
}

/// Spawn the Tier-1 watcher for one worktree. Returns the join handle so the
/// supervisor can await shutdown. The function only fails if `notify` itself
/// can't be constructed; per-path watch failures are best-effort and produce
/// `WatchDegraded { InotifyFailure }` events.
pub fn spawn(
    git: BoundedClient,
    wt: ResolvedWorktree,
    tx: broadcast::Sender<Event>,
    debounce: Duration,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if let Err(e) = run(&git, &wt, &tx, debounce, &cancel).await {
            warn!(target: "mogitor::watch::tier1",
                 wt = %wt.wt, error = %e, "tier1 task ended with error");
        }
    })
}

async fn run(
    git: &BoundedClient,
    wt: &ResolvedWorktree,
    tx: &broadcast::Sender<Event>,
    debounce: Duration,
    cancel: &CancellationToken,
) -> Result<(), notify::Error> {
    // Channel from the (sync) notify callback into our async loop.
    let (raw_tx, mut raw_rx) = mpsc::unbounded_channel::<notify::Result<notify::Event>>();
    let mut watcher: RecommendedWatcher = notify::recommended_watcher(move |res| {
        // `notify` invokes this callback off our tokio runtime. We *must not*
        // block here — the channel send is non-blocking.
        let _ = raw_tx.send(res);
    })?;

    install_watches(&mut watcher, wt, tx);
    debug!(target: "mogitor::watch::tier1", wt = %wt.wt, "watches installed");

    // Debounce timers per (wt, query). We re-arm a timer with each event; when
    // it expires we run the query and emit. Implemented with a JoinSet keyed
    // by `Query` plus a guard map.
    let pending: Arc<Mutex<std::collections::HashMap<Query, tokio::task::JoinHandle<()>>>> =
        Arc::new(Mutex::new(std::collections::HashMap::new()));

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                debug!(target: "mogitor::watch::tier1", wt = %wt.wt, "cancelled");
                // Drop the watcher to release inotify slots immediately.
                drop(watcher);
                return Ok(());
            }
            ev = raw_rx.recv() => {
                let Some(res) = ev else { return Ok(()); };
                let event = match res {
                    Ok(e) => e,
                    Err(e) => {
                        warn!(target: "mogitor::watch::tier1",
                             wt = %wt.wt, error = %e, "notify event error");
                        emit_degraded_inotify(tx, wt.wt, &e.to_string());
                        continue;
                    }
                };
                handle_raw(git, wt, tx, &pending, &event, debounce).await;
            }
        }
    }
}

fn install_watches(
    watcher: &mut RecommendedWatcher,
    wt: &ResolvedWorktree,
    tx: &broadcast::Sender<Event>,
) {
    // We watch the gitdir non-recursively (HEAD, index, locks at top level)
    // and the `logs/` and `refs/` subtrees recursively (small directories,
    // handful of watches each). Same for the common gitdir.
    let mut try_watch = |path: PathBuf, recursive: RecursiveMode| {
        if let Err(e) = watcher.watch(&path, recursive) {
            // Per non-negotiable: any single path failure is best-effort.
            warn!(target: "mogitor::watch::tier1",
                 wt = %wt.wt, ?path, error = %e, "watch install failed");
            emit_degraded_inotify(tx, wt.wt, &e.to_string());
        }
    };

    try_watch(wt.gitdir.clone(), RecursiveMode::NonRecursive);
    if wt.common_dir != wt.gitdir {
        try_watch(wt.common_dir.clone(), RecursiveMode::NonRecursive);
    }
    // Recursive: refs/heads, packed-refs lives at common_dir top, so the
    // non-recursive watch above already covers it. logs/ and rebase-* may
    // not exist yet but `notify::watch` errors gracefully on missing path.
    let logs = wt.gitdir.join("logs");
    if logs.exists() {
        try_watch(logs, RecursiveMode::Recursive);
    }
    let refs = wt.common_dir.join("refs");
    if refs.exists() {
        try_watch(refs, RecursiveMode::Recursive);
    }
}

fn emit_degraded_inotify(tx: &broadcast::Sender<Event>, wt: WtId, msg: &str) {
    let _ = tx.send(Event::new(
        now_wall(),
        wt,
        EventKind::WatchDegraded {
            reason: mogitor_domain::WatchDegradeReason::InotifyFailure(msg.to_owned()),
        },
    ));
}

async fn handle_raw(
    git: &BoundedClient,
    wt: &ResolvedWorktree,
    tx: &broadcast::Sender<Event>,
    pending: &Arc<Mutex<std::collections::HashMap<Query, tokio::task::JoinHandle<()>>>>,
    event: &notify::Event,
    debounce: Duration,
) {
    // For lock files we have to differentiate create vs remove to emit the
    // `held` boolean correctly. Other queries are debounced by Query kind.
    use notify::EventKind as NK;

    // **Critical**: ignore pure-read events. Each git invocation we ourselves
    // make (snapshot, debounced re-queries) opens HEAD/index/refs — those
    // generate `IN_ACCESS` inotify events that, if classified, would trigger
    // *another* git invocation. Even with --no-optional-locks the feedback
    // is constant: a 50ms debounce never fires because the timer is reset
    // by the next read.
    if matches!(event.kind, NK::Access(_)) {
        return;
    }

    // For lock-file events we need a per-path "held=true|false" decision.
    // `Modify(Name(Both))` carries two paths: idx 0 is the source (removed),
    // idx 1 is the destination (created). Other event kinds apply uniformly
    // to every path in the vec.
    let lock_held_for = |idx: usize| -> Option<bool> {
        match event.kind {
            NK::Create(_) => Some(true),
            NK::Remove(_) => Some(false),
            NK::Modify(notify::event::ModifyKind::Name(notify::event::RenameMode::From)) => {
                Some(false)
            }
            NK::Modify(notify::event::ModifyKind::Name(notify::event::RenameMode::To)) => {
                Some(true)
            }
            NK::Modify(notify::event::ModifyKind::Name(notify::event::RenameMode::Both)) => {
                // First path is source (false), second is destination (true).
                Some(idx > 0)
            }
            // `Modify(Data(_))` on a lock file is uninteresting — the lock
            // is held throughout, and the only state-edge of interest is
            // create/remove. Don't double-emit on data writes.
            _ => None,
        }
    };

    for (i, path) in event.paths.iter().enumerate() {
        let cls = classify(wt, path);
        match cls {
            Some(Classification::IndexLock(_)) => {
                // Lock create/remove are *immediate* — no debounce. The whole
                // value of the LockChanged event is its tight coupling to
                // the underlying filesystem state.
                if let Some(held) = lock_held_for(i) {
                    let _ = tx.send(Event::new(
                        now_wall(),
                        wt.wt,
                        EventKind::LockChanged {
                            lock: LockKind::Index,
                            held,
                        },
                    ));
                    if !held {
                        // Lock released → state may have changed.
                        arm(pending, wt, git, tx, Query::IndexStat, debounce).await;
                    }
                }
            }
            Some(Classification::HeadLock(_)) => {
                if let Some(held) = lock_held_for(i) {
                    let _ = tx.send(Event::new(
                        now_wall(),
                        wt.wt,
                        EventKind::LockChanged {
                            lock: LockKind::Head,
                            held,
                        },
                    ));
                }
            }
            Some(Classification::Head) => {
                arm(pending, wt, git, tx, Query::Head, debounce).await;
                arm(pending, wt, git, tx, Query::Upstream, debounce).await;
            }
            Some(Classification::LogsHead) => {
                arm(pending, wt, git, tx, Query::Head, debounce).await;
            }
            Some(Classification::Index) => {
                arm(pending, wt, git, tx, Query::IndexStat, debounce).await;
            }
            Some(Classification::Rebase) => {
                arm(pending, wt, git, tx, Query::Rebase, debounce).await;
                arm(pending, wt, git, tx, Query::IndexStat, debounce).await;
            }
            Some(Classification::Refs) => {
                arm(pending, wt, git, tx, Query::Upstream, debounce).await;
            }
            None => {
                // Many notify events are uninteresting metadata changes etc.
                // Debug-log them at finer granularity to keep traces clean.
                if matches!(event.kind, NK::Modify(_) | NK::Create(_) | NK::Remove(_)) {
                    debug!(target: "mogitor::watch::tier1",
                         wt = %wt.wt, ?path, kind = ?event.kind, "uncategorised tier1 path");
                }
            }
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Classification {
    Head,
    LogsHead,
    Index,
    /// `index.lock` event; `bool` = true on create, false on remove/modify.
    IndexLock(bool),
    HeadLock(bool),
    Rebase,
    Refs,
}

fn classify(wt: &ResolvedWorktree, path: &Path) -> Option<Classification> {
    // Strip the leading gitdir/common_dir prefix to get the path tail.
    if let Ok(rel) = path.strip_prefix(&wt.gitdir) {
        return classify_in_gitdir(rel);
    }
    if let Ok(rel) = path.strip_prefix(&wt.common_dir) {
        return classify_in_common(rel);
    }
    None
}

fn classify_in_gitdir(rel: &Path) -> Option<Classification> {
    let s = rel.to_string_lossy();
    let s = s.as_ref();
    match s {
        "HEAD" => Some(Classification::Head),
        "index" => Some(Classification::Index),
        "index.lock" => Some(Classification::IndexLock(true)),
        "HEAD.lock" => Some(Classification::HeadLock(true)),
        "MERGE_HEAD" | "CHERRY_PICK_HEAD" | "REVERT_HEAD" | "BISECT_LOG" => {
            Some(Classification::Rebase)
        }
        _ if s.starts_with("logs/HEAD") => Some(Classification::LogsHead),
        _ if s.starts_with("rebase-merge") || s.starts_with("rebase-apply") => {
            Some(Classification::Rebase)
        }
        // Refs that happen to live in the per-worktree gitdir (e.g. a linked
        // worktree's `HEAD` already covered above; this branch covers any
        // future refs/ proliferation in the gitdir tree).
        _ if s.starts_with("refs/") => Some(Classification::Refs),
        _ => None,
    }
}

fn classify_in_common(rel: &Path) -> Option<Classification> {
    let s = rel.to_string_lossy();
    let s = s.as_ref();
    if s == "packed-refs" {
        return Some(Classification::Refs);
    }
    if s.starts_with("refs/") {
        return Some(Classification::Refs);
    }
    None
}

/// Re-arm (or arm) the debounce timer for one query bucket. If a timer is
/// already running, we cancel it and start a fresh one — i.e. the burst
/// collapses into the *last* event in the window. Standard "trailing-edge
/// debounce" semantics.
async fn arm(
    pending: &Arc<Mutex<std::collections::HashMap<Query, tokio::task::JoinHandle<()>>>>,
    wt: &ResolvedWorktree,
    git: &BoundedClient,
    tx: &broadcast::Sender<Event>,
    q: Query,
    debounce: Duration,
) {
    let git = git.clone();
    let tx = tx.clone();
    let wt = wt.clone();

    let mut map = pending.lock().await;
    if let Some(prev) = map.remove(&q) {
        prev.abort();
    }
    let handle = tokio::spawn(async move {
        tokio::time::sleep(debounce).await;
        run_query(&git, &wt, &tx, q).await;
    });
    map.insert(q, handle);
}

async fn run_query(
    git: &BoundedClient,
    wt: &ResolvedWorktree,
    tx: &broadcast::Sender<Event>,
    q: Query,
) {
    match q {
        Query::Head => {
            match git.head(&wt.cwd).await {
                Ok(head) => {
                    let _ = tx.send(Event::new(
                        now_wall(),
                        wt.wt,
                        EventKind::HeadMoved {
                            sha: head.sha,
                            branch: head.branch,
                            summary: head.summary,
                            author: head.author,
                        },
                    ));
                }
                Err(e) => debug!(target: "mogitor::watch::tier1",
                                wt = %wt.wt, error = %e, "head query failed"),
            }
        }
        Query::Upstream => match git.upstream(&wt.cwd).await {
            Ok(upstream) => {
                let _ = tx.send(Event::new(
                    now_wall(),
                    wt.wt,
                    EventKind::UpstreamCounted { upstream },
                ));
            }
            Err(e) => debug!(target: "mogitor::watch::tier1",
                            wt = %wt.wt, error = %e, "upstream query failed"),
        },
        Query::IndexStat => {
            // First emit the bare `IndexChanged` fact — it's a "something
            // moved" pulse; downstream UI uses it to bump heat even before
            // the diff numbers come back.
            let _ = tx.send(Event::new(now_wall(), wt.wt, EventKind::IndexChanged));
            if !wt.is_bare {
                if let Ok(stat) = git.diff_shortstat(&wt.cwd).await {
                    let _ = tx.send(Event::new(
                        now_wall(),
                        wt.wt,
                        EventKind::DiffStatChanged { stat },
                    ));
                }
                if let Ok(status) = git.status_v2(&wt.cwd).await {
                    let _ = tx.send(Event::new(
                        now_wall(),
                        wt.wt,
                        EventKind::ConflictChanged {
                            files: status.conflict_files,
                        },
                    ));
                }
            }
        }
        Query::Rebase => {
            if let Ok(state) = git.rebase_state(&wt.gitdir).await {
                let _ = tx.send(Event::new(
                    now_wall(),
                    wt.wt,
                    EventKind::RebaseChanged { state },
                ));
            }
            if !wt.is_bare && let Ok(status) = git.status_v2(&wt.cwd).await {
                let _ = tx.send(Event::new(
                    now_wall(),
                    wt.wt,
                    EventKind::ConflictChanged {
                        files: status.conflict_files,
                    },
                ));
            }
        }
    }
}
