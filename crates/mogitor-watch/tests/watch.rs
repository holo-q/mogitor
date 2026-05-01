//! Integration tests for `mogitor-watch`.
//!
//! These tests exercise the watcher against a real `git` binary inside a
//! tempdir. They are deliberately defensive about timing — every `recv` is
//! bounded by `tokio::time::timeout` to keep CI honest.

mod fixture;

use std::time::Duration;

use mogitor_domain::{LockKind, WatchDegradeReason};
use mogitor_event::EventKind;
use mogitor_watch::{Tier2Mode, Watch, WatchOpts};
use tempfile::TempDir;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use fixture::{drain_for, ensure_git, init_repo, init_sample_project, run_in, wait_for};

/// Build opts pointed at a single root with sane test defaults — short
/// debounce so live deltas land within ~1s.
fn opts_for(root: &std::path::Path) -> WatchOpts {
    WatchOpts {
        roots: vec![root.to_path_buf()],
        tier2: Tier2Mode::Off, // keep the surface small for most tests
        per_worktree_max_watches: 4096,
        global_max_watches: 65_536,
        debounce: Duration::from_millis(50),
        proc_scan_interval: Duration::from_secs(60),
        git_call_timeout: Duration::from_secs(5),
        git_global_concurrency: 4,
    }
}

/// Spawn `Watch::run` in the background and return the broadcast Sender, an
/// already-subscribed Receiver, and the cancellation token + join handle.
fn spawn_watch(opts: WatchOpts) -> (
    broadcast::Sender<mogitor_event::Event>,
    broadcast::Receiver<mogitor_event::Event>,
    CancellationToken,
    tokio::task::JoinHandle<()>,
) {
    init_tracing();
    let (tx, rx) = broadcast::channel(1024);
    let cancel = CancellationToken::new();
    let watch = Watch::new(opts);
    let tx_for_run = tx.clone();
    let cancel_for_run = cancel.clone();
    let handle = tokio::spawn(async move {
        let _ = watch.run(tx_for_run, cancel_for_run).await;
    });
    (tx, rx, cancel, handle)
}

fn init_tracing() {
    use std::sync::Once;
    use tracing_subscriber::{fmt, EnvFilter};
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if std::env::var("RUST_LOG").is_ok() {
            let _ = fmt()
                .with_env_filter(EnvFilter::from_default_env())
                .with_writer(std::io::stderr)
                .try_init();
        }
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_finds_init_repo() {
    ensure_git();
    let tmp = TempDir::new().unwrap();
    let repo = tmp.path().join("a");
    std::fs::create_dir(&repo).unwrap();
    init_repo(&repo);

    let (_tx, mut rx, cancel, handle) = spawn_watch(opts_for(tmp.path()));

    let ev = wait_for(&mut rx, 5, |k| matches!(k, EventKind::WorktreeDiscovered { .. })).await;
    if let EventKind::WorktreeDiscovered { toplevel, is_bare, .. } = ev.kind {
        let canon_repo = std::fs::canonicalize(&repo).unwrap();
        let canon_top = toplevel.as_ref().map(|p| std::fs::canonicalize(p).unwrap());
        assert_eq!(canon_top, Some(canon_repo));
        assert!(!is_bare);
    } else {
        unreachable!()
    }

    cancel.cancel();
    let _ = handle.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn prologue_is_emitted_before_live_deltas() {
    ensure_git();
    let tmp = TempDir::new().unwrap();
    let repo = tmp.path().join("a");
    std::fs::create_dir(&repo).unwrap();
    init_repo(&repo);

    let (_tx, mut rx, cancel, handle) = spawn_watch(opts_for(tmp.path()));

    // Collect the prologue burst — give it a bit of time to settle.
    let events = drain_for(&mut rx, Duration::from_millis(800)).await;
    assert!(
        !events.is_empty(),
        "expected at least the WorktreeDiscovered prologue event"
    );

    // First event must be WorktreeDiscovered. Cleanup repos with no diff
    // and no upstream produce only WorktreeDiscovered + HeadMoved.
    assert!(matches!(events[0].kind, EventKind::WorktreeDiscovered { .. }));
    // HeadMoved should land second; we don't enforce others (clean repo skips them).
    assert!(events
        .iter()
        .any(|e| matches!(e.kind, EventKind::HeadMoved { .. })));
    let head_idx = events
        .iter()
        .position(|e| matches!(e.kind, EventKind::HeadMoved { .. }))
        .unwrap();
    let disc_idx = events
        .iter()
        .position(|e| matches!(e.kind, EventKind::WorktreeDiscovered { .. }))
        .unwrap();
    assert!(disc_idx < head_idx, "Discovered must precede HeadMoved");

    cancel.cancel();
    let _ = handle.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn head_moved_after_commit() {
    ensure_git();
    let tmp = TempDir::new().unwrap();
    let repo = tmp.path().join("a");
    std::fs::create_dir(&repo).unwrap();
    init_repo(&repo);

    let (_tx, mut rx, cancel, handle) = spawn_watch(opts_for(tmp.path()));

    // Drain the prologue HeadMoved.
    let _prologue = wait_for(&mut rx, 5, |k| matches!(k, EventKind::HeadMoved { .. })).await;

    // Make a new commit; expect a fresh HeadMoved within ~2s (debounce + git).
    std::fs::write(repo.join("x.txt"), "x\n").unwrap();
    run_in(&repo, &["add", "x.txt"]);
    run_in(&repo, &["commit", "-m", "add x"]);

    let ev = wait_for(&mut rx, 5, |k| matches!(k, EventKind::HeadMoved { .. })).await;
    if let EventKind::HeadMoved { summary, .. } = ev.kind {
        assert_eq!(summary, "add x");
    }

    cancel.cancel();
    let _ = handle.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn index_changed_after_stage() {
    ensure_git();
    let tmp = TempDir::new().unwrap();
    let repo = tmp.path().join("a");
    std::fs::create_dir(&repo).unwrap();
    init_repo(&repo);

    let (_tx, mut rx, cancel, handle) = spawn_watch(opts_for(tmp.path()));
    // Drain prologue.
    let _ = wait_for(&mut rx, 5, |k| matches!(k, EventKind::HeadMoved { .. })).await;

    std::fs::write(repo.join("y.txt"), "y\n").unwrap();
    run_in(&repo, &["add", "y.txt"]);

    let _ = wait_for(&mut rx, 5, |k| matches!(k, EventKind::IndexChanged)).await;
    let _ = wait_for(&mut rx, 5, |k| matches!(k, EventKind::DiffStatChanged { .. })).await;

    cancel.cancel();
    let _ = handle.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lock_changed_when_lock_appears() {
    ensure_git();
    let tmp = TempDir::new().unwrap();
    let repo = tmp.path().join("a");
    std::fs::create_dir(&repo).unwrap();
    init_repo(&repo);

    let (_tx, mut rx, cancel, handle) = spawn_watch(opts_for(tmp.path()));
    let _ = wait_for(&mut rx, 5, |k| matches!(k, EventKind::HeadMoved { .. })).await;

    // Tier1 watch installation is async — wait a beat so the inotify
    // descriptors are armed before we touch the gitdir.
    tokio::time::sleep(Duration::from_millis(200)).await;

    let lock_path = repo.join(".git").join("index.lock");
    std::fs::write(&lock_path, b"").unwrap();

    let _ = wait_for(&mut rx, 5, |k| {
        matches!(k, EventKind::LockChanged { lock: LockKind::Index, held: true })
    })
    .await;

    // Give the watcher a beat between create and remove — create+remove in
    // the same inotify queue page can otherwise coalesce (or arrive out of
    // order, depending on kernel) and the test would see only one edge.
    tokio::time::sleep(Duration::from_millis(100)).await;

    std::fs::remove_file(&lock_path).unwrap();
    let _ = wait_for(&mut rx, 5, |k| {
        matches!(k, EventKind::LockChanged { lock: LockKind::Index, held: false })
    })
    .await;

    cancel.cancel();
    let _ = handle.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bare_repo_marked_degraded() {
    ensure_git();
    let tmp = TempDir::new().unwrap();
    let repo = tmp.path().join("bare");
    std::fs::create_dir(&repo).unwrap();
    run_in(&repo, &["init", "--bare", "--initial-branch=main"]);

    let mut opts = opts_for(tmp.path());
    opts.tier2 = Tier2Mode::Auto; // bare-repo branch fires regardless of mode
    let (_tx, mut rx, cancel, handle) = spawn_watch(opts);

    let _ = wait_for(&mut rx, 5, |k| {
        matches!(k, EventKind::WatchDegraded { reason: WatchDegradeReason::BareRepo })
    })
    .await;

    cancel.cancel();
    let _ = handle.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tier2_budget_exceeded_degrades() {
    ensure_git();
    let tmp = TempDir::new().unwrap();
    let repo = tmp.path().join("a");
    std::fs::create_dir(&repo).unwrap();
    init_repo(&repo);

    let mut opts = opts_for(tmp.path());
    opts.tier2 = Tier2Mode::On;
    opts.per_worktree_max_watches = 0; // forces the over-budget branch
    let (_tx, mut rx, cancel, handle) = spawn_watch(opts);

    let _ = wait_for(&mut rx, 5, |k| {
        matches!(k, EventKind::WatchDegraded { reason: WatchDegradeReason::BudgetExceeded { .. } })
    })
    .await;

    cancel.cancel();
    let _ = handle.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tier2_ignores_file_reads() {
    ensure_git();
    let tmp = TempDir::new().unwrap();
    let repo = tmp.path().join("a");
    std::fs::create_dir(&repo).unwrap();
    init_repo(&repo);

    let mut opts = opts_for(tmp.path());
    opts.tier2 = Tier2Mode::On;
    let (_tx, mut rx, cancel, handle) = spawn_watch(opts);

    // Drain the discovery/prologue burst and give Tier-2 a beat to arm its
    // recursive watch. The assertion below is about the read transition only.
    let _ = wait_for(&mut rx, 5, |k| matches!(k, EventKind::HeadMoved { .. })).await;
    let _ = drain_for(&mut rx, Duration::from_millis(250)).await;
    tokio::time::sleep(Duration::from_millis(150)).await;

    let read_path = repo.join("README.md");
    let _ = std::fs::read_to_string(&read_path).unwrap();
    let after_read = drain_for(&mut rx, Duration::from_millis(300)).await;
    assert!(
        after_read
            .iter()
            .all(|e| !matches!(e.kind, EventKind::WorkTreeTouched { .. })),
        "pure file reads must not emit WorkTreeTouched: {after_read:#?}"
    );

    cancel.cancel();
    let _ = handle.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tier2_read_storm_across_sample_projects_does_not_ping() {
    ensure_git();
    let tmp = TempDir::new().unwrap();
    let alpha = tmp.path().join("alpha");
    let beta = tmp.path().join("beta");
    std::fs::create_dir(&alpha).unwrap();
    std::fs::create_dir(&beta).unwrap();
    let alpha_files = init_sample_project(&alpha, "alpha");
    let beta_files = init_sample_project(&beta, "beta");

    let mut opts = opts_for(tmp.path());
    opts.tier2 = Tier2Mode::On;
    let (_tx, mut rx, cancel, handle) = spawn_watch(opts);

    wait_for_discoveries(&mut rx, 2).await;
    let _ = drain_for(&mut rx, Duration::from_millis(600)).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    // A local stand-in for compiler/LSP/indexer behavior: read source, tests,
    // docs, and config across multiple worktrees. Reads are not edit activity;
    // this must not flash either project in the dashboard.
    for _ in 0..8 {
        for path in alpha_files.iter().chain(beta_files.iter()) {
            let _ = std::fs::read(path).unwrap();
        }
    }

    let after_reads = drain_for(&mut rx, Duration::from_millis(700)).await;
    assert!(
        after_reads
            .iter()
            .all(|e| !matches!(e.kind, EventKind::WorkTreeTouched { .. })),
        "read storm must not emit WorkTreeTouched: {after_reads:#?}"
    );

    cancel.cancel();
    let _ = handle.await;
}

async fn wait_for_discoveries(rx: &mut broadcast::Receiver<mogitor_event::Event>, count: usize) {
    let fut = async {
        let mut seen = 0usize;
        while seen < count {
            match rx.recv().await {
                Ok(ev) if matches!(ev.kind, EventKind::WorktreeDiscovered { .. }) => {
                    seen += 1;
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => panic!("bus closed"),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), fut)
        .await
        .expect("timed out waiting for discovered worktrees");
}
