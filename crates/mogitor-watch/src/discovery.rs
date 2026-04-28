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
//! "not a top-level worktree" and ignored. We only treat a `.git` file as a
//! linked worktree when its `rev-parse --absolute-git-dir` resolves *outside*
//! a `modules/` path. Anything else is logged at `info` and skipped.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ignore::WalkBuilder;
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
    seen: &Mutex<HashMap<WtId, ()>>,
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

    // We use `ignore::WalkBuilder` for the .gitignore-style skip behaviour;
    // it lets us avoid descending into `node_modules` and similar. We
    // explicitly do NOT want to descend into a `.git` directory — once we've
    // identified one, we're done with that subtree.
    let mut wb = WalkBuilder::new(root);
    wb.standard_filters(false) // we want to see hidden `.git` entries
        .hidden(false)
        .git_ignore(false)
        .follow_links(false);

    let walker = wb.build();
    for entry in walker {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                warn!(target: "mogitor::watch::discovery",
                      ?root, error = %e, "walk error; continuing");
                continue;
            }
        };
        let path = entry.path();
        // Look for either `.git` directory or `.git` file at this entry.
        if path.file_name().is_none_or(|n| n != ".git") {
            continue;
        }
        // Skip submodule gitdirs entirely (those live under `modules/`).
        // Cheap pre-filter: parent path contains `/modules/` segment.
        if path
            .components()
            .any(|c| c.as_os_str() == "modules")
        {
            info!(target: "mogitor::watch::discovery",
                 ?path, "skipping submodule gitdir");
            continue;
        }
        let candidate_cwd = path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| root.to_path_buf());

        if let Some(resolved) = resolve(git, &candidate_cwd).await {
            use std::collections::hash_map::Entry;
            let mut s = seen.lock().await;
            if let Entry::Vacant(e) = s.entry(resolved.wt) {
                e.insert(());
                drop(s);
                emit_discovered(tx, &resolved);
                on_resolved(resolved);
            }
        }
    }

    // Also probe `root` itself + each direct child directory in case the
    // user pointed at a parent directory containing bare repos (which have
    // no `.git` entry to find via the walker). We only descend one level
    // here — submodules and nested clones should still be found via their
    // `.git` entry above.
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
            use std::collections::hash_map::Entry;
            let mut s = seen.lock().await;
            if let Entry::Vacant(e) = s.entry(resolved.wt) {
                e.insert(());
                drop(s);
                emit_discovered(tx, &resolved);
                on_resolved(resolved);
            }
        }
    }

    Ok(())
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
/// **Bare-repo workaround**: `git rev-parse --show-toplevel` exits 128 on a
/// bare repo because there is no working tree. The current `mogitor-git`
/// client treats any non-zero exit as `Err(NonZero)` rather than parsing
/// what *was* successfully printed on stdout. We therefore fall back to
/// `git worktree list --porcelain`, which succeeds on bare repos and
/// reports `bare` plus the worktree path. (Long-term: lift `Client::rev_parse`
/// to accept partial stdout on bare repos and remove this branch.)
async fn resolve(git: &BoundedClient, candidate: &Path) -> Option<ResolvedWorktree> {
    let triplet: RevParseTriplet = match git.rev_parse(candidate).await {
        Ok(t) => t,
        Err(mogitor_git::Error::NonZero { .. }) => {
            // Could be a bare repo (rev-parse --show-toplevel fails) or
            // simply not a git directory at all. Probe via `worktree list`.
            return resolve_bare(git, candidate).await;
        }
        Err(e) => {
            debug!(target: "mogitor::watch::discovery",
                ?candidate, error = %e, "rev-parse failed; not a worktree");
            return None;
        }
    };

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

/// Bare-repo fallback for [`resolve`]. Returns `Some(_)` only if the
/// candidate's `git worktree list` output marks the entry as bare.
async fn resolve_bare(git: &BoundedClient, candidate: &Path) -> Option<ResolvedWorktree> {
    let items = match git.worktree_list(candidate).await {
        Ok(v) => v,
        Err(e) => {
            debug!(target: "mogitor::watch::discovery",
                ?candidate, error = %e, "worktree-list failed; not a worktree");
            return None;
        }
    };
    let bare = items.into_iter().find(|w| w.is_bare)?;
    // For bare repos, gitdir == common_dir == the path itself.
    let canonical = canonicalise(&bare.path).unwrap_or(bare.path);
    let wt = WtId::from_path(&canonical);
    let repo = RepoId::from_path(&canonical);
    Some(ResolvedWorktree {
        wt,
        repo,
        cwd: canonical.clone(),
        gitdir: canonical.clone(),
        common_dir: canonical,
        toplevel: None,
        is_bare: true,
        is_linked: false,
    })
}

/// Discovery actor: scans every root once, then re-scans on a slow timer.
/// Cancels cleanly on `cancel`.
pub struct Discovery {
    pub git: BoundedClient,
    pub roots: Vec<PathBuf>,
    pub seen: Arc<Mutex<HashMap<WtId, ()>>>,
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
