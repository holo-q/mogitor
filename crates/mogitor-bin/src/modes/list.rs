//! `mogitor list` — print every discovered worktree under each root and exit.
//!
//! No TUI, no recorder, no watchers. Just runs Discovery's `scan_root` once
//! per root and dumps a table to stdout. Useful for scripting + sanity-checking
//! that mogitor sees what you expect before launching the dashboard.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use mogitor_domain::WtId;
use mogitor_event::Event;
use mogitor_git::{BoundedClient, Client};
use mogitor_watch::discovery::{ResolvedWorktree, scan_root};
use tokio::sync::{Mutex, broadcast};

pub struct ListOpts {
    pub roots: Vec<PathBuf>,
    pub git_call_timeout: Duration,
    pub git_global_concurrency: usize,
}

pub async fn run(opts: ListOpts) -> Result<()> {
    let client = Client::new(opts.git_call_timeout);
    let git = BoundedClient::new(client, opts.git_global_concurrency);
    let seen = Arc::new(Mutex::new(HashMap::<WtId, PathBuf>::new()));

    // Discovery is wired around a broadcast bus + an `on_resolved` callback;
    // we don't need the bus output here (nobody to subscribe), but `scan_root`
    // still expects a Sender. Use a 1-slot bus and discard sends.
    let (tx, _rx) = broadcast::channel::<Event>(16);

    let mut collected: Vec<ResolvedWorktree> = Vec::new();
    for root in &opts.roots {
        let on_resolved = |r: ResolvedWorktree| collected.push(r);
        if let Err(e) = scan_root(&git, root, &seen, &tx, on_resolved).await {
            eprintln!("warning: scan of {} failed: {e}", root.display());
        }
    }

    print_table(&collected);
    Ok(())
}

fn print_table(wts: &[ResolvedWorktree]) {
    if wts.is_empty() {
        println!("(no worktrees found)");
        return;
    }
    let mut sorted: Vec<&ResolvedWorktree> = wts.iter().collect();
    sorted.sort_by(|a, b| a.cwd.cmp(&b.cwd));

    let id_w = 8;
    let path_w = sorted
        .iter()
        .map(|w| w.cwd.display().to_string().len())
        .max()
        .unwrap_or(0)
        .max(4);

    println!(
        "{:<id_w$}  {:<path_w$}  flags",
        "wt",
        "path",
        id_w = id_w,
        path_w = path_w
    );
    let id_dash = "-".repeat(id_w);
    let path_dash = "-".repeat(path_w);
    println!("{id_dash}  {path_dash}  -----");

    for w in &sorted {
        let flags = match (w.is_bare, w.is_linked) {
            (true, _) => "bare",
            (false, true) => "linked",
            (false, false) => "",
        };
        println!(
            "{:<id_w$}  {:<path_w$}  {}",
            short_id(&w.wt),
            w.cwd.display(),
            flags,
            id_w = id_w,
            path_w = path_w
        );
    }

    println!("\n{} worktrees", sorted.len());
}

fn short_id(wt: &WtId) -> String {
    let s = wt.to_string();
    s.chars().take(8).collect()
}
