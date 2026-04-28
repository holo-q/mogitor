//! `mogitor list` — converged-snapshot leaderboard reader.
//!
//! Runs the same pipeline mogitor uses live, but as a one-shot:
//!
//!   discovery::scan_root → snapshot::compose per wt → AppCore::apply
//!     → sort worktrees by Heat::now() → print table → exit
//!
//! No watchers, no recorder, no TUI. Stdout-friendly so the output pipes
//! into shell tools. Heat-sorted output makes this the cheapest "what am
//! I working on right now?" dump in the toolbox — and the same answer
//! the TUI would converge to once the snapshot prologue finished.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use mogitor_domain::{Mono, WtId, now_mono, now_wall, wall_to_mono};
use mogitor_event::Event;
use mogitor_git::{BoundedClient, Client};
use mogitor_state::{AppCore, Worktree};
use mogitor_watch::discovery::{ResolvedWorktree, scan_root};
use mogitor_watch::snapshot;
use tokio::sync::{Mutex, broadcast};
use tokio::task::JoinSet;

pub struct ListOpts {
    pub roots: Vec<PathBuf>,
    pub git_call_timeout: Duration,
    pub git_global_concurrency: usize,
}

pub async fn run(opts: ListOpts) -> Result<()> {
    let client = Client::new(opts.git_call_timeout);
    let git = BoundedClient::new(client, opts.git_global_concurrency);
    let seen = Arc::new(Mutex::new(HashMap::<WtId, PathBuf>::new()));

    // Discovery still needs an Event sink even though we don't subscribe
    // (scan_root emits WorktreeDiscovered onto the bus before invoking the
    // callback). Capacity is generous because the live mode collects them
    // synchronously through the closure; we mirror that.
    let (tx, _rx) = broadcast::channel::<Event>(4096);

    // 1. Discover every worktree under each root.
    let mut resolved: Vec<ResolvedWorktree> = Vec::new();
    for root in &opts.roots {
        let collector = |r: ResolvedWorktree| resolved.push(r);
        if let Err(e) = scan_root(&git, root, &seen, &tx, collector).await {
            eprintln!("warning: scan of {} failed: {e}", root.display());
        }
    }

    if resolved.is_empty() {
        println!("(no worktrees found)");
        return Ok(());
    }

    // 2. Run snapshot::compose for every wt in parallel. BoundedClient
    //    already caps git concurrency, so spawning N tasks just lets the
    //    semaphore queue them — much faster than serial awaits when N is
    //    in the tens to hundreds.
    let mut set: JoinSet<(ResolvedWorktree, Vec<Event>)> = JoinSet::new();
    for r in resolved {
        let git_c = git.clone();
        set.spawn(async move {
            let evs = snapshot::compose(&git_c, r.wt, &r.cwd, &r.gitdir, r.is_bare)
                .await
                .unwrap_or_default();
            (r, evs)
        });
    }

    // 3. Apply discovery + prologue events into a fresh AppCore.
    let mut core = AppCore::new();
    let now_w = now_wall();
    let now_m = now_mono();

    while let Some(joined) = set.join_next().await {
        let Ok((r, events)) = joined else { continue };

        // Synthesize the WorktreeDiscovered event ourselves — scan_root
        // emitted it onto the bus we never subscribed to.
        let disc = Event::new(
            now_w,
            r.wt,
            mogitor_event::EventKind::WorktreeDiscovered {
                repo: r.repo,
                toplevel: r.toplevel.clone(),
                gitdir: r.gitdir.clone(),
                common_dir: r.common_dir.clone(),
                is_bare: r.is_bare,
                is_linked: r.is_linked,
            },
        );
        core.apply(&disc, wall_to_mono(disc.at, now_w, now_m));

        for ev in events {
            let mono = wall_to_mono(ev.at, now_w, now_m);
            core.apply(&ev, mono);
        }
    }

    // 4. Heat-sorted print.
    print_table(&core, &opts.roots, now_m);
    Ok(())
}

fn print_table(core: &AppCore, roots: &[PathBuf], now: Mono) {
    let mut wts: Vec<&Worktree> = core.worktrees().collect();
    wts.sort_by(|a, b| {
        let ha = a.heat.now(now);
        let hb = b.heat.now(now);
        // Heat desc, ties broken by recency desc.
        hb.partial_cmp(&ha)
            .unwrap_or(core::cmp::Ordering::Equal)
            .then_with(|| b.last_event_at.cmp(&a.last_event_at))
    });

    let path_w = wts
        .iter()
        .map(|w| display_path(w, roots).chars().count())
        .max()
        .unwrap_or(4)
        .max(4);
    let branch_w = wts
        .iter()
        .map(|w| w.branch.as_deref().unwrap_or("-").chars().count())
        .max()
        .unwrap_or(6)
        .clamp(6, 20);

    let dash6 = "-".repeat(6);
    let dash_path = "-".repeat(path_w);
    let dash_branch = "-".repeat(branch_w);
    let dash10 = "-".repeat(10);

    println!(
        "{:>6}  {:<path_w$}  {:<branch_w$}  {:>10}  changes",
        "heat",
        "path",
        "branch",
        "last",
        path_w = path_w,
        branch_w = branch_w,
    );
    println!("{dash6}  {dash_path}  {dash_branch}  {dash10}  -------");

    for w in &wts {
        let path = display_path(w, roots);
        let branch = fit(w.branch.as_deref().unwrap_or("-"), branch_w);
        let heat = w.heat.now(now);
        let last = relative_time(w.last_event_wall);
        let changes = if w.diff_stat.is_clean() {
            "(clean)".to_string()
        } else {
            format!(
                "+{} -{} F{}",
                w.diff_stat.insertions, w.diff_stat.deletions, w.diff_stat.files
            )
        };
        println!(
            "{heat:>6.1}  {path:<path_w$}  {branch}  {last:>10}  {changes}",
            path_w = path_w,
        );
    }

    println!("\n{} worktrees", wts.len());
}

/// Path for display: relative to the longest matching `--root`, falling back
/// to the absolute path when no root contains it. Empty result (path equals
/// the root itself) becomes the basename.
fn display_path(w: &Worktree, roots: &[PathBuf]) -> String {
    let path: &std::path::Path = w.toplevel.as_deref().unwrap_or(w.gitdir.as_path());
    let stripped = roots
        .iter()
        .filter(|r| path.starts_with(r))
        .max_by_key(|r| r.as_os_str().len())
        .and_then(|r| path.strip_prefix(r).ok())
        .unwrap_or(path);
    if stripped.as_os_str().is_empty() {
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("?")
            .to_string()
    } else {
        stripped.display().to_string()
    }
}

fn fit(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n <= w {
        format!("{s:<w$}")
    } else if w <= 1 {
        "…".chars().take(w).collect()
    } else {
        let skip = n - (w - 1);
        let tail: String = s.chars().skip(skip).collect();
        format!("…{tail}")
    }
}

/// Compact "Xs/m/h/d/mo/y ago" rendering of a wall-time delta.
fn relative_time(t: time::OffsetDateTime) -> String {
    let now = now_wall();
    let secs = (now - t).whole_seconds();
    if secs < 0 {
        return "future".to_string();
    }
    let s = secs as u64;
    if s < 60 {
        format!("{s}s ago")
    } else if s < 3600 {
        format!("{}m ago", s / 60)
    } else if s < 86_400 {
        format!("{}h ago", s / 3600)
    } else if s < 86_400 * 30 {
        format!("{}d ago", s / 86_400)
    } else if s < 86_400 * 365 {
        format!("{}mo ago", s / (86_400 * 30))
    } else {
        format!("{}y ago", s / (86_400 * 365))
    }
}
