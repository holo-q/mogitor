//! Shared fixture helpers for `mogitor-watch` integration tests.
//!
//! Same pattern as `mogitor-git`'s fixture: build a real repo in a tempdir
//! with a deterministic identity. We additionally provide helpers to drive
//! `Watch::run` in the background and a generic event-poller that bounds
//! every wait under `tokio::time::timeout`.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use mogitor_event::{Event, EventKind};
use tokio::sync::broadcast;

pub fn ensure_git() {
    let r = Command::new("git").arg("--version").output();
    if r.is_err() || !r.unwrap().status.success() {
        panic!("`git` not on PATH; integration tests require it");
    }
}

pub fn run_in(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LANG", "C")
        .env("LC_ALL", "C")
        .output()
        .expect("spawn git");
    if !out.status.success() {
        panic!(
            "git {args:?} in {dir:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Initialise a fresh repo with one committed file, identity configured, no signing.
pub fn init_repo(dir: &Path) {
    run_in(dir, &["init", "--initial-branch=main"]);
    run_in(dir, &["config", "user.email", "test@example.com"]);
    run_in(dir, &["config", "user.name", "Test"]);
    run_in(dir, &["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("README.md"), "hello\n").expect("write");
    run_in(dir, &["add", "README.md"]);
    run_in(dir, &["commit", "-m", "initial"]);
}

/// Initialise a repo shaped like a small real project instead of a one-file
/// smoke fixture. This stays fully local and deterministic; no network clones,
/// no dependency downloads. The goal is to make watcher tests exercise the kind
/// of source/config/doc fan-out that compilers and agents actually read.
pub fn init_sample_project(dir: &Path, name: &str) -> Vec<PathBuf> {
    init_repo(dir);

    let files = [
        ("Cargo.toml", format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n")),
        ("src/lib.rs", format!("pub fn {name}_answer() -> u32 {{ 42 }}\n")),
        ("src/main.rs", format!("fn main() {{ println!(\"{name}\"); }}\n")),
        ("tests/smoke.rs", format!("#[test]\nfn {name}_smoke() {{ assert_eq!(2 + 2, 4); }}\n")),
        ("docs/notes.md", format!("# {name}\n\nlocal sampler project\n")),
        ("config/example.toml", format!("name = \"{name}\"\n")),
        ("scripts/check.sh", "cargo check\n".to_string()),
    ];

    let mut paths = vec![dir.join("README.md")];
    for (rel, body) in files {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("mkdir sample tree");
        }
        std::fs::write(&path, body).expect("write sample file");
        paths.push(path);
    }

    run_in(dir, &["add", "."]);
    run_in(dir, &["commit", "-m", "add sampler tree"]);
    paths
}

/// Wait until the predicate matches an event from the bus, or fail.
///
/// The integration tests live or die by their timeouts: we *must* bound every
/// wait so a regression never hangs CI. 5 seconds is generous on local
/// hardware; bump it (locally only!) when debugging.
pub async fn wait_for<F>(rx: &mut broadcast::Receiver<Event>, secs: u64, mut pred: F) -> Event
where
    F: FnMut(&EventKind) -> bool,
{
    let dur = Duration::from_secs(secs);
    let fut = async {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    if pred(&ev.kind) {
                        return ev;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => panic!("bus closed"),
            }
        }
    };
    tokio::time::timeout(dur, fut)
        .await
        .expect("timed out waiting for matching event")
}

/// Drain & collect every event for `dur` — useful when checking *order* of a
/// burst (e.g. snapshot prologue assertions).
pub async fn drain_for(
    rx: &mut broadcast::Receiver<Event>,
    dur: Duration,
) -> Vec<Event> {
    let mut out = Vec::new();
    let _ = tokio::time::timeout(dur, async {
        loop {
            match rx.recv().await {
                Ok(ev) => out.push(ev),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    })
    .await;
    out
}
