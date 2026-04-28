//! Discovery actor.
//!
//! ARCHITECTURE.md §8 worktree resolution: per discovered candidate, run
//! `git rev-parse --absolute-git-dir --git-common-dir --is-bare-repository
//! --show-toplevel`. The triplet is the source of truth — never guess at
//! gitdir/common-dir from the directory layout.
//!
//! Responsibilities:
//! - Walk each configured root, looking for `.git` (file or directory) and
//!   detecting bare repos (a directory whose own `rev-parse` says
//!   `is_bare_repository = true`).
//! - For each candidate, call `BoundedClient::rev_parse` and construct
//!   the canonical `WtId`.
//! - Emit `WorktreeDiscovered` once per worktree.
//! - Hand the resolved triplet off to the supervisor (via a callback) so
//!   one [`crate::actor::WatcherActor`] gets spawned per worktree.
//!
//! Submodule policy (non-negotiable #3): submodules are skipped.
//! `.git` files inside `<superproject>/.git/modules/<name>` are treated as
//! "not a top-level worktree" and ignored.
//!
//! # Walk strategy
//! 1. Parallel walker (`ignore::WalkBuilder::build_parallel`), `nproc.min(8)`
//!    threads.
//! 2. `filter_entry` prunes hot waste: `node_modules`, `target`, `dist`,
//!    `build`, `.venv`, `__pycache__`, `.next`, `.nuxt`, `vendor`. These
//!    are short-circuited at directory entry — never `stat`-ed deeper.
//! 3. `filter_entry` also prunes any path equal to a previously-discovered
//!    worktree's canonical toplevel/gitdir. This is the load-bearing
//!    re-scan optimisation: we never re-walk inside repos we already know.
//! 4. The visitor returns `WalkState::Skip` on a `.git` entry — we record
//!    the parent as a candidate but don't descend into git internals.
//! 5. Resolution (`git rev-parse`) runs sequentially after the walk.
//!    `BoundedClient` already enforces global concurrency, so back-to-back
//!    awaits run as fast as the semaphore allows.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Instant;

use ignore::{WalkBuilder, WalkState};
use mogitor_domain::{RepoId, WtId, now_wall};
use mogitor_event::{Event, EventKind};
use mogitor_git::{BoundedClient, RevParseTriplet};
use tokio::sync::{broadcast, Mutex};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::error::Error;

/// Resolved per-worktree fact bundle handed to the supervisor.
#[derive(Clone, Debug)]
pub struct ResolvedWorktree {
    pub wt: WtId,
    pub repo: RepoId,
    pub cwd: PathBuf,            // canonical toplevel, OR canonical gitdir for bare
    pub gitdir: PathBuf,         // absolute gitdir
    pub common_dir: PathBuf,     // common gitdir (refs, packed-refs, objects)
    pub toplevel: Option<PathBuf>,
    pub is_bare: bool,
    pub is_linked: bool,
}

/// Directory names pruned at every level of the walk. Conservative list:
/// each entry is high-signal "build artefact / dependency cache" and almost
/// never legitimately contains a tracked `.git`. If a user genuinely needs
/// to monitor a vendored repo under one of these, they can lower the prune
/// in `WatchOpts` (TODO; not configurable yet).
///
/// Shared with `tier2`, which uses the same list to drop noisy
/// `WorkTreeTouched` events. The two contexts are aligned by intent: dirs
/// we never want to descend into during discovery are also dirs we never
/// want to emit edit-heat for.
pub(crate) const PRUNE_DIRS: &[&[u8]] = &[
    b"node_modules",
    b"target",
    b"dist",
    b"build",
    b".venv",
    b"venv",
    b"__pycache__",
    b".pytest_cache",
    b".mypy_cache",
    b".tox",
    b".next",
    b".nuxt",
    b"vendor",
    b"_build",
    b".gradle",
    b".m2",
    b"bower_components",
    // Data / reference dumps and scratch dirs. Almost never source-of-truth
    // code; almost always huge churning subtrees that drown the leaderboard
    // with WorkTreeTouched noise. Pruned at every depth.
    b"training",
    b"references",
    b"corpus",
    b"corpora",
    b"tmp",
];

/// Prefixes matched in addition to [`PRUNE_DIRS`]. A directory whose name
/// **starts with** one of these byte patterns is pruned. Lets us catch
/// suffixed variants like `training-l1`, `training_v2`, `references-old`
/// without enumerating every permutation. Conservative: each entry must
/// be a clear marker that's almost-never used as a real source dir.
pub(crate) const PRUNE_DIR_PREFIXES: &[&[u8]] = &[
    b"training-",
    b"training_",
    b"references-",
    b"references_",
    b"corpus-",
    b"corpus_",
];

/// Single predicate combining exact + prefix match. Both the discovery
/// walker (`filter_entry`) and the tier-2 event filter route through this so
/// we never drift between the two contexts.
pub(crate) fn is_prune_name(name_bytes: &[u8]) -> bool {
    PRUNE_DIRS.contains(&name_bytes)
        || PRUNE_DIR_PREFIXES
            .iter()
            .any(|p| name_bytes.starts_with(p))
}

/// Walk a single root once; emit one `WorktreeDiscovered` per resolved
/// worktree and call `on_resolved` so the caller can spawn a watcher actor.
///
/// Best-effort: any per-candidate failure (rev-parse error, canonicalisation
/// error, …) is logged and the candidate is skipped, never propagated. The
/// broadcast `tx` is the only fatal channel — if it's closed there are no
/// consumers and there's no point continuing.
pub async fn scan_root(
    git: &BoundedClient,
    root: &Path,
    seen: &Mutex<HashMap<WtId, PathBuf>>,
    tx: &broadcast::Sender<Event>,
    mut on_resolved: impl FnMut(ResolvedWorktree),
) -> Result<(), Error> {
    if !tokio::fs::try_exists(root).await.map_err(|e| Error::BadRoot {
        path: root.to_path_buf(),
        source: e,
    })? {
        return Err(Error::BadRoot {
            path: root.to_path_buf(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "root missing"),
        });
    }

    // Snapshot the set of canonical paths we've already discovered so the
    // walker can prune them without holding the async mutex.
    let known_paths: Arc<HashSet<PathBuf>> =
        Arc::new(seen.lock().await.values().cloned().collect());

    // Run the parallel walk on a blocking thread so it doesn't pin the
    // tokio runtime. Returns a list of candidate worktree CWDs (parents of
    // `.git` entries).
    let root_pb = root.to_path_buf();
    let walk_started = Instant::now();
    let candidates = tokio::task::spawn_blocking(move || parallel_walk(&root_pb, known_paths))
        .await
        .map_err(|e| Error::BadRoot {
            path: root.to_path_buf(),
            source: std::io::Error::other(format!("walker join failed: {e}")),
        })?;
    let walk_elapsed = walk_started.elapsed();

    info!(
        target: "mogitor::watch::discovery",
        ?root,
        candidates = candidates.len(),
        elapsed_ms = walk_elapsed.as_millis() as u64,
        "parallel walk complete"
    );

    // Sequential resolve: each rev-parse is bounded inside `BoundedClient`,
    // which already enforces per-cwd serialization + global concurrency. A
    // tight `await` loop is functionally equivalent to firing N futures.
    for cwd in candidates {
        if let Some(resolved) = resolve(git, &cwd).await {
            try_emit(seen, tx, &mut on_resolved, resolved).await;
        }
    }

    // Bare-repo extra pass. Bare repos have no `.git` entry the walker can
    // find by name, so we explicitly probe `root` itself + each direct
    // child directory. Anything found via the regular walk above will
    // have been added to `seen` already and is short-circuited here.
    let mut bare_candidates: Vec<PathBuf> = vec![root.to_path_buf()];
    if let Ok(rd) = std::fs::read_dir(root) {
        for entry in rd.flatten() {
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                bare_candidates.push(entry.path());
            }
        }
    }
    for candidate in bare_candidates {
        if let Some(resolved) = resolve(git, &candidate).await
            && resolved.is_bare
        {
            try_emit(seen, tx, &mut on_resolved, resolved).await;
        }
    }

    Ok(())
}

/// Parallel `.git`-finder. Returns the list of candidate worktree CWDs
/// (parent dirs of each `.git` entry found).
///
/// Synchronous and blocking — call from `spawn_blocking`.
fn parallel_walk(root: &Path, known_paths: Arc<HashSet<PathBuf>>) -> Vec<PathBuf> {
    let candidates: Arc<StdMutex<Vec<PathBuf>>> = Arc::new(StdMutex::new(Vec::new()));

    let threads = std::thread::available_parallelism()
        .map(|n| n.get().min(8))
        .unwrap_or(4);

    let mut wb = WalkBuilder::new(root);
    let known_for_filter = known_paths;
    wb.standard_filters(false)  // we want to see hidden `.git` entries
        .hidden(false)
        .git_ignore(false)
        .follow_links(false)
        .threads(threads)
        .filter_entry(move |e| {
            // Prune well-known waste at any depth (exact + prefix match).
            if is_prune_name(e.file_name().as_encoded_bytes()) {
                return false;
            }
            // Re-scan optimisation: skip the entire subtree of a worktree
            // we've already discovered. The walker is recursive, so this
            // also prunes `<known>/.git`, `<known>/src`, etc. — anything
            // beneath a known toplevel.
            if known_for_filter.contains(e.path()) {
                return false;
            }
            true
        });

    let cands_for_visitor = candidates.clone();
    wb.build_parallel().run(|| {
        let cands = cands_for_visitor.clone();
        Box::new(move |entry| match entry {
            Ok(e) => {
                if e.file_name() == ".git" {
                    // Submodule pre-filter: a `.git` underneath a `modules/`
                    // path lives inside a parent repo's gitdir and is not a
                    // top-level worktree.
                    if e.path().components().any(|c| c.as_os_str() == "modules") {
                        debug!(
                            target: "mogitor::watch::discovery",
                            path = ?e.path(),
                            "skipping submodule gitdir"
                        );
                        return WalkState::Skip;
                    }
                    if let Some(parent) = e.path().parent()
                        && let Ok(mut v) = cands.lock()
                    {
                        v.push(parent.to_path_buf());
                    }
                    // Don't descend into git internals (`refs/`, `objects/`,
                    // `logs/`, `worktrees/`, …). Saves the millions-of-stats
                    // failure mode of the v1 walker.
                    WalkState::Skip
                } else {
                    WalkState::Continue
                }
            }
            Err(err) => {
                warn!(
                    target: "mogitor::watch::discovery",
                    error = %err,
                    "walk error; continuing"
                );
                WalkState::Skip
            }
        })
    });

    // The visitor's Arc clone (`cands_for_visitor`) is still alive in this
    // function scope, so `try_unwrap` would fail. Just drain the mutex.
    let mut guard = candidates.lock().expect("walker mutex poisoned");
    std::mem::take(&mut *guard)
}

/// Insert into `seen` and fan out via `on_resolved` only if the wt is new.
/// The path stored in `seen` is the canonical toplevel (or gitdir for bare),
/// which the next scan's `parallel_walk` uses to prune the subtree.
async fn try_emit(
    seen: &Mutex<HashMap<WtId, PathBuf>>,
    tx: &broadcast::Sender<Event>,
    on_resolved: &mut impl FnMut(ResolvedWorktree),
    resolved: ResolvedWorktree,
) {
    use std::collections::hash_map::Entry;
    let mut s = seen.lock().await;
    if let Entry::Vacant(e) = s.entry(resolved.wt) {
        // Use the canonical toplevel for prune (bare repos: gitdir).
        let prune_key = resolved
            .toplevel
            .clone()
            .unwrap_or_else(|| resolved.gitdir.clone());
        e.insert(prune_key);
        drop(s);
        emit_discovered(tx, &resolved);
        on_resolved(resolved);
    }
}

fn emit_discovered(tx: &broadcast::Sender<Event>, r: &ResolvedWorktree) {
    let kind = EventKind::WorktreeDiscovered {
        repo: r.repo,
        toplevel: r.toplevel.clone(),
        gitdir: r.gitdir.clone(),
        common_dir: r.common_dir.clone(),
        is_bare: r.is_bare,
        is_linked: r.is_linked,
    };
    let _ = tx.send(Event::new(now_wall(), r.wt, kind));
}

/// Resolve one candidate path into a [`ResolvedWorktree`] via
/// `git rev-parse`. Returns `None` if the candidate isn't a git worktree
/// (or if any I/O error occurred — those are logged and skipped).
///
/// `Client::rev_parse` already handles bare repos: it issues
/// `--show-toplevel` as a separate invocation and tolerates the bare-repo
/// non-zero exit, so the returned triplet has `is_bare = true` and
/// `toplevel = None`. We do not need a separate bare-repo path here.
async fn resolve(git: &BoundedClient, candidate: &Path) -> Option<ResolvedWorktree> {
    let triplet: RevParseTriplet = match git.rev_parse(candidate).await {
        Ok(t) => t,
        Err(e) => {
            debug!(target: "mogitor::watch::discovery",
                ?candidate, error = %e, "rev-parse failed; not a worktree");
            return None;
        }
    };

    // Submodule post-filter (non-negotiable #3). A submodule's `.git` file
    // points into the superproject's `<common>/modules/<name>`. The cheap
    // pre-filter (visitor: any path component == "modules") only catches
    // `.git` entries that live inside a `modules/` directory, which is the
    // less-common case. Most submodules have their `.git` file at the
    // worktree root (e.g. `<super>/sub/.git`); only the *gitdir it points to*
    // sits under `modules/`. Catch that here, after rev-parse has resolved it.
    if triplet
        .absolute_gitdir
        .starts_with(triplet.git_common_dir.join("modules"))
    {
        debug!(target: "mogitor::watch::discovery",
            ?candidate, gitdir = ?triplet.absolute_gitdir,
            "skipping submodule (gitdir under <common>/modules)");
        return None;
    }

    // is_linked = the gitdir is *not* directly inside the toplevel/.git path.
    // We compute this off the triplet rather than re-stat'ing, which would race.
    let is_linked = match (&triplet.toplevel, &triplet.absolute_gitdir) {
        (Some(top), gd) => gd != &top.join(".git"),
        _ => false,
    };

    // Canonicalise the cwd we use for the WtId hash. This is the only way to
    // get a stable id across `~/foo` vs `/home/me/foo` etc.
    let canonical_cwd = if let Some(top) = &triplet.toplevel {
        canonicalise(top).unwrap_or_else(|| top.clone())
    } else {
        canonicalise(&triplet.absolute_gitdir).unwrap_or_else(|| triplet.absolute_gitdir.clone())
    };
    let wt = WtId::from_path(&canonical_cwd);

    // RepoId is keyed on the *common* gitdir's parent — the directory hosting
    // refs/objects. For a regular repo this is `<top>/.git`, so the parent is
    // `<top>`; for linked worktrees it's the canonical original repo. For
    // bare repos it's the gitdir itself.
    let canonical_common = canonicalise(&triplet.git_common_dir)
        .unwrap_or_else(|| triplet.git_common_dir.clone());
    let repo = RepoId::from_path(&canonical_common);

    Some(ResolvedWorktree {
        wt,
        repo,
        cwd: canonical_cwd,
        gitdir: triplet.absolute_gitdir,
        common_dir: triplet.git_common_dir,
        toplevel: triplet.toplevel,
        is_bare: triplet.is_bare,
        is_linked,
    })
}

fn canonicalise(p: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(p).ok()
}

/// Discovery actor: scans every root once, then re-scans on a slow timer.
/// Cancels cleanly on `cancel`.
pub struct Discovery {
    pub git: BoundedClient,
    pub roots: Vec<PathBuf>,
    pub seen: Arc<Mutex<HashMap<WtId, PathBuf>>>,
}

impl Discovery {
    pub async fn run<F>(self, tx: broadcast::Sender<Event>, cancel: CancellationToken, mut on_resolved: F)
    where
        F: FnMut(ResolvedWorktree) + Send,
    {
        let mut iv = tokio::time::interval(std::time::Duration::from_secs(30));
        iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            // Fire immediately on first tick (Tokio's default).
            tokio::select! {
                _ = cancel.cancelled() => {
                    debug!(target: "mogitor::watch::discovery", "cancelled");
                    return;
                }
                _ = iv.tick() => {
                    for root in &self.roots {
                        if let Err(e) = scan_root(&self.git, root, &self.seen, &tx, &mut on_resolved).await {
                            warn!(target: "mogitor::watch::discovery",
                                 ?root, error = %e, "scan_root failed");
                        }
                    }
                }
            }
        }
    }
}
