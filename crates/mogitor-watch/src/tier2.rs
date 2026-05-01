//! Tier-2 (optional, budgeted) working-tree watcher.
//!
//! ARCHITECTURE.md §8: ignore-aware via `ignore` crate; falls back to
//! mtime-walk polling at 2 Hz when the budget is exceeded; emits
//! `WatchDegraded` on degradation.
//!
//! Decision tree at startup:
//!  1. Bare repo → `WatchDegraded { BareRepo }`, return.
//!  2. Tier2Mode::Off → `WatchDegraded { IgnoredByConfig }`, return.
//!  3. Walk the working tree under `ignore::WalkBuilder` with standard filters.
//!     Count directories. If count > `per_worktree_max_watches` →
//!     `WatchDegraded { BudgetExceeded {..} }` and switch to polling.
//!  4. Otherwise, install a recursive notify watch on the toplevel, debounce
//!     write/create/remove/rename events into `WorkTreeTouched` batches. Pure
//!     reads (`Access`) are intentionally ignored: compilers, language servers,
//!     and search tools read huge repo surfaces, and read traffic is not user
//!     edit activity.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ignore::WalkBuilder;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::Match;
use mogitor_domain::{WatchDegradeReason, now_wall};
use mogitor_event::{Event, EventKind};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use tracing::{debug, trace, warn};

use crate::discovery::{ResolvedWorktree, is_prune_name};
use crate::opts::Tier2Mode;

/// Editor temp-file suffixes we never want to surface as edit heat.
/// Vim swap files, emacs autosave, generic backup tildes, OS index files.
const EDITOR_TEMP_SUFFIXES: &[&[u8]] = &[
    b".swp", b".swo", b".swn",
    b"~",
    b".tmp",
];

/// Editor temp file prefixes (lockfiles, partials).
const EDITOR_TEMP_PREFIXES: &[&[u8]] = &[
    b".#",      // emacs lockfiles
    b"#",       // emacs autosave (#name#)
    b".~lock.", // libreoffice
    b"~$",      // ms office
];

/// Exact filenames that are pure noise.
const EDITOR_TEMP_EXACT: &[&[u8]] = &[
    b".DS_Store",
    b"Thumbs.db",
    b"4913", // vim's atomic-write probe file
];

/// Decide whether a notify event path should be dropped before it ever
/// reaches the debounce buffer. The chain is short-circuit: cheapest checks
/// first, gitignore last (it does suffix-trie work).
fn should_drop_event(p: &Path, wt: &ResolvedWorktree, gi: &Gitignore) -> bool {
    // 1. Inside this worktree's gitdir — that's tier-1's job.
    if p.starts_with(&wt.gitdir) { return true; }
    // 2. Inside the common gitdir (relevant for linked worktrees, where
    //    `wt.gitdir` is `<repo>/.git/worktrees/<name>` and the shared refs/
    //    objects live in `<repo>/.git`).
    if wt.common_dir != wt.gitdir && p.starts_with(&wt.common_dir) {
        return true;
    }
    // 3. Any path component that matches the shared waste list (target/,
    //    node_modules/, .venv/, dist/, training-l1/, …). Catches every
    //    depth, not just the toplevel — a vendored `target/` deep inside
    //    a workspace is still pruned.
    for c in p.components() {
        if is_prune_name(c.as_os_str().as_encoded_bytes()) {
            return true;
        }
    }
    // 4. Editor temp / lock / OS-index files.
    if let Some(name) = p.file_name() {
        let bytes = name.as_encoded_bytes();
        if EDITOR_TEMP_EXACT.contains(&bytes) {
            return true;
        }
        if EDITOR_TEMP_SUFFIXES.iter().any(|s| bytes.ends_with(s)) {
            return true;
        }
        if EDITOR_TEMP_PREFIXES.iter().any(|s| bytes.starts_with(s)) {
            return true;
        }
    }
    // 5. Repo's own .gitignore. Pass `false` for is_dir — we don't stat
    //    here; this is the path that misses dir-only globs (rare in real
    //    `.gitignore`s) but never costs us a syscall per event.
    if let Some(top) = wt.toplevel.as_deref() {
        let rel = p.strip_prefix(top).unwrap_or(p);
        if matches!(gi.matched(rel, false), Match::Ignore(_)) {
            return true;
        }
    }
    false
}

/// Build a `Gitignore` matcher rooted at `top` from the worktree's
/// `<top>/.gitignore` plus `<gitdir>/info/exclude`. Nested gitignores in
/// subdirectories are not loaded (would require walking the tree); the
/// PRUNE_DIRS backstop covers the most common nested ignores anyway.
fn build_gitignore(top: &Path, gitdir: &Path) -> Gitignore {
    let mut b = GitignoreBuilder::new(top);
    let _ = b.add(top.join(".gitignore"));
    let _ = b.add(gitdir.join("info").join("exclude"));
    b.build().unwrap_or_else(|_| Gitignore::empty())
}

/// True for notify events that only say "someone read or closed a file".
///
/// Tier-2 is an edit-heat source. Treating access events as touches made tools
/// like `cargo check`, rust-analyzer, ripgrep, or backup/indexing jobs flash
/// rows merely because they read files. Tier-1 has the same gate for gitdir
/// reads; keep the two watcher tiers aligned.
fn is_read_only_event(kind: &notify::EventKind) -> bool {
    use notify::event::{AccessKind, AccessMode};

    match kind {
        // Linux/inotify commonly reports `Open(Any)` before both reads and
        // writes; it is not a durable mutation edge. The useful write signal is
        // `Close(Write)`, which means a write handle closed after possible data
        // changes. Everything else in Access-space is read/open bookkeeping and
        // should not flash a row.
        notify::EventKind::Access(AccessKind::Close(AccessMode::Write)) => false,
        notify::EventKind::Access(_) => true,
        _ => false,
    }
}

pub fn spawn(
    wt: ResolvedWorktree,
    tx: broadcast::Sender<Event>,
    mode: Tier2Mode,
    per_wt_budget: u32,
    debounce: Duration,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        run(&wt, &tx, mode, per_wt_budget, debounce, &cancel).await;
    })
}

async fn run(
    wt: &ResolvedWorktree,
    tx: &broadcast::Sender<Event>,
    mode: Tier2Mode,
    per_wt_budget: u32,
    debounce: Duration,
    cancel: &CancellationToken,
) {
    if wt.is_bare {
        emit_degraded(tx, wt, WatchDegradeReason::BareRepo);
        return;
    }
    if matches!(mode, Tier2Mode::Off) {
        emit_degraded(tx, wt, WatchDegradeReason::IgnoredByConfig);
        return;
    }
    let Some(top) = wt.toplevel.as_ref() else {
        emit_degraded(tx, wt, WatchDegradeReason::BareRepo);
        return;
    };

    // Count ignore-aware directory entries to make the budget call. The walk
    // is bounded — we stop early once we've crossed the budget rather than
    // enumerating the whole tree on monorepos. The result of the budget
    // check is independent of the precise count beyond the budget.
    let observed = count_dirs_capped(top, per_wt_budget.saturating_add(1));
    if observed > per_wt_budget {
        emit_degraded(
            tx,
            wt,
            WatchDegradeReason::BudgetExceeded {
                observed,
                budget: per_wt_budget,
            },
        );
        run_polling(wt, tx, debounce, cancel).await;
        return;
    }

    // Install one recursive watch and debounce events into batches.
    let (raw_tx, mut raw_rx) = mpsc::unbounded_channel::<notify::Result<notify::Event>>();
    let mut watcher: RecommendedWatcher = match notify::recommended_watcher(move |res| {
        let _ = raw_tx.send(res);
    }) {
        Ok(w) => w,
        Err(e) => {
            warn!(target: "mogitor::watch::tier2",
                 wt = %wt.wt, error = %e, "tier2 watcher init failed");
            emit_degraded(tx, wt, WatchDegradeReason::InotifyFailure(e.to_string()));
            run_polling(wt, tx, debounce, cancel).await;
            return;
        }
    };

    if let Err(e) = watcher.watch(top, RecursiveMode::Recursive) {
        warn!(target: "mogitor::watch::tier2",
             wt = %wt.wt, top = ?top, error = %e, "tier2 install failed");
        emit_degraded(tx, wt, WatchDegradeReason::InotifyFailure(e.to_string()));
        run_polling(wt, tx, debounce, cancel).await;
        return;
    }

    let gitignore = build_gitignore(top, &wt.gitdir);
    let mut buffered: HashSet<PathBuf> = HashSet::new();

    loop {
        // Tick = the deadline of the current debounce window (or "never" when
        // no events are buffered). We use a regular interval-style sleep
        // measured from the first event in the burst.
        let tick = if buffered.is_empty() {
            // Park for a long time; will be aborted by other branches.
            tokio::time::sleep(Duration::from_secs(3600))
        } else {
            tokio::time::sleep(debounce)
        };
        tokio::pin!(tick);

        tokio::select! {
            _ = cancel.cancelled() => {
                drop(watcher);
                return;
            }
            ev = raw_rx.recv() => {
                let Some(res) = ev else { return; };
                match res {
                    Ok(e) => {
                        if is_read_only_event(&e.kind) {
                            trace!(
                                target: "mogitor::watch::tier2",
                                wt = %wt.wt,
                                kind = ?e.kind,
                                paths = ?e.paths,
                                "dropping read-only tier2 event"
                            );
                            continue;
                        }
                        for p in e.paths {
                            if should_drop_event(&p, wt, &gitignore) { continue; }
                            buffered.insert(p);
                        }
                    }
                    Err(e) => {
                        warn!(target: "mogitor::watch::tier2",
                             wt = %wt.wt, error = %e, "notify error");
                        emit_degraded(tx, wt,
                                     WatchDegradeReason::InotifyFailure(e.to_string()));
                    }
                }
            }
            _ = &mut tick, if !buffered.is_empty() => {
                let paths: Vec<PathBuf> = buffered.drain().collect();
                trace!(
                    target: "mogitor::watch::tier2",
                    wt = %wt.wt,
                    count = paths.len(),
                    paths = ?paths,
                    "emitting WorkTreeTouched from notify transition"
                );
                let _ = tx.send(Event::new(
                    now_wall(), wt.wt, EventKind::WorkTreeTouched { paths },
                ));
            }
        }
    }
}

fn count_dirs_capped(root: &std::path::Path, cap: u32) -> u32 {
    let mut wb = WalkBuilder::new(root);
    wb.standard_filters(true)
        .git_ignore(true)
        .hidden(true)
        .follow_links(false);
    let mut n: u32 = 0;
    for entry in wb.build() {
        if let Ok(entry) = entry
            && entry.file_type().is_some_and(|t| t.is_dir())
        {
            n = n.saturating_add(1);
            if n >= cap {
                break;
            }
        }
    }
    n
}

async fn run_polling(
    wt: &ResolvedWorktree,
    tx: &broadcast::Sender<Event>,
    _debounce: Duration,
    cancel: &CancellationToken,
) {
    // 2 Hz mtime walk over toplevel + first directory level. We don't want
    // to recurse the whole tree from a poll loop; this is a coarse "is
    // anything moving" pulse, much like Tier-1's IndexChanged.
    let Some(top) = wt.toplevel.as_ref() else {
        return;
    };
    let gitignore = build_gitignore(top, &wt.gitdir);
    let mut last_seen: std::collections::HashMap<PathBuf, std::time::SystemTime> =
        std::collections::HashMap::new();
    let mut iv = tokio::time::interval(Duration::from_millis(500));
    iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = iv.tick() => {
                let mut touched: Vec<PathBuf> = Vec::new();
                if let Ok(rd) = tokio::fs::read_dir(top).await {
                    let mut rd = rd;
                    while let Ok(Some(entry)) = rd.next_entry().await {
                        let p = entry.path();
                        if should_drop_event(&p, wt, &gitignore) { continue; }
                        if let Ok(meta) = entry.metadata().await
                            && let Ok(m) = meta.modified()
                        {
                            match last_seen.get(&p) {
                                Some(&prev) if prev == m => {}
                                _ => {
                                    last_seen.insert(p.clone(), m);
                                    touched.push(p);
                                }
                            }
                        }
                    }
                }
                if !touched.is_empty() {
                    trace!(
                        target: "mogitor::watch::tier2",
                        wt = %wt.wt,
                        count = touched.len(),
                        paths = ?touched,
                        "emitting WorkTreeTouched from polling mtime transition"
                    );
                    let _ = tx.send(Event::new(
                        now_wall(), wt.wt,
                        EventKind::WorkTreeTouched { paths: touched },
                    ));
                }
            }
        }
    }
}

fn emit_degraded(
    tx: &broadcast::Sender<Event>,
    wt: &ResolvedWorktree,
    reason: WatchDegradeReason,
) {
    debug!(target: "mogitor::watch::tier2",
         wt = %wt.wt, ?reason, "tier2 degraded");
    let _ = tx.send(Event::new(
        now_wall(),
        wt.wt,
        EventKind::WatchDegraded { reason },
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_notify_events_are_not_edit_activity() {
        let kind = notify::EventKind::Access(notify::event::AccessKind::Any);
        assert!(is_read_only_event(&kind));
    }

    #[test]
    fn write_notify_events_are_edit_activity() {
        let modify = notify::EventKind::Modify(notify::event::ModifyKind::Data(
            notify::event::DataChange::Any,
        ));
        assert!(!is_read_only_event(&modify));

        let close_write = notify::EventKind::Access(notify::event::AccessKind::Close(
            notify::event::AccessMode::Write,
        ));
        assert!(!is_read_only_event(&close_write));
    }
}
