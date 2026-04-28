//! Smoke tests for the bin composition root.
//!
//! These tests deliberately stop short of bringing up a real ratatui Terminal
//! (raw mode + alt screen) — `cargo test` runs many tests in parallel and
//! contending for the controlling tty would be a recipe for flake. Instead we
//! reach for the same primitives the modes use (broadcast bus, Recorder,
//! Replayer) and verify the topology end-to-end.
//!
//! Coverage:
//! 1. **`replay_emits_events_onto_bus`** — a synthetic 3-event JSONL is fed
//!    through the same Replayer the replay mode uses; the receiver on the
//!    broadcast bus must see all three. Proves the producer half of replay.
//! 2. **`recorder_writes_events_received_via_bus`** — the live-mode recorder
//!    pattern: clone the broadcast Sender, subscribe a Receiver, drive a few
//!    events through, assert the JSONL grows. Proves the recorder consumer
//!    works without bringing up the watcher.
//! 3. **`mode_entry_points_compile`** — a compile-time check that `live::run`,
//!    `headless::run`, `replay::run`, and `analyze::run` all exist with the
//!    expected shapes. The mere presence of this `mod` reference would catch
//!    drift even without invocation; we additionally assemble the opt
//!    structs to exercise their public fields.

use std::path::PathBuf;
use std::time::Duration;

use mogitor_domain::{Sha, WtId, now_wall};
use mogitor_event::{Event, EventKind};
use mogitor_store::{Recorder, Replayer};
use tokio::sync::broadcast;

/// Build a deterministic synthetic event for a given index. We use HeadMoved
/// because it round-trips through serde without needing fixture paths.
fn synth(i: u32) -> Event {
    let wt = WtId::from_path(std::path::Path::new(&format!("/tmp/wt-{i}")));
    Event::new(
        now_wall(),
        wt,
        EventKind::HeadMoved {
            sha: Sha::new("a".repeat(40)).expect("valid sha"),
            branch: Some(format!("branch-{i}")),
            summary: format!("commit {i}"),
            author: "test".into(),
        },
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replay_emits_events_onto_bus() {
    // 1. Write a synthetic JSONL log.
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("trace.jsonl");
    let mut rec = Recorder::open(&log).await.unwrap();
    for i in 0..3 {
        rec.write(&synth(i)).await.unwrap();
    }
    drop(rec);

    // 2. Wire a Replayer → broadcast::Sender pipeline (the same pattern
    //    `modes::replay::run` uses internally, sans TUI).
    let (tx, mut rx) = broadcast::channel::<Event>(64);
    let log_path = log.clone();
    let producer = tokio::spawn(async move {
        let mut r = Replayer::open(&log_path).await.unwrap();
        while let Some(e) = r.next().await.unwrap() {
            // No receivers means TUI exited — for the test we always have
            // one, so this should never error.
            tx.send(e).unwrap();
        }
    });

    // 3. Receive all three events with a generous timeout. If the bus shape
    //    diverges (e.g. Sender drops too early) the timeout catches it.
    for _ in 0..3 {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("timed out waiting for replayed event")
            .expect("recv error");
        assert!(matches!(ev.kind, EventKind::HeadMoved { .. }));
    }

    producer.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recorder_writes_events_received_via_bus() {
    // Mirrors `modes::live::run`'s recorder branch:
    //   - main task owns broadcast::Sender<Event>
    //   - recorder task subscribes and writes everything to JSONL
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("live-trace.jsonl");

    let (tx, _) = broadcast::channel::<Event>(64);
    let mut rec = Recorder::open(&log).await.unwrap();
    let mut rrx = tx.subscribe();

    let writer = tokio::spawn(async move {
        // Same pattern as `modes::live` — no cancel needed for the test, the
        // sender drop will close the channel.
        while let Ok(e) = rrx.recv().await {
            rec.write(&e).await.unwrap();
        }
    });

    for i in 0..5 {
        tx.send(synth(i)).unwrap();
    }
    drop(tx);
    tokio::time::timeout(Duration::from_secs(5), writer)
        .await
        .expect("recorder writer hung")
        .expect("recorder writer task panicked");

    // The JSONL file must have at least 5 lines (one per event).
    let body = std::fs::read_to_string(&log).unwrap();
    let lines = body.lines().count();
    assert_eq!(lines, 5, "expected 5 events in {log:?}, got {lines}");

    // Each line round-trips back through the Replayer cleanly.
    let mut r = Replayer::open(&log).await.unwrap();
    let mut count = 0;
    while let Some(_e) = r.next().await.unwrap() {
        count += 1;
    }
    assert_eq!(count, 5);
}

/// Compile-time + value-shape check: every mode entry point exists, takes the
/// shape we promise, and accepts a CancellationToken for shutdown.
///
/// We don't `await` any of these — they would each try to bring up real I/O
/// (Terminal, watchers, JSONL files). Instead we cast the function pointer to
/// the expected signature: that fails to compile if the mode shape drifts.
#[test]
fn mode_entry_points_have_expected_shape() {
    use std::future::Future;
    use std::pin::Pin;

    use tokio_util::sync::CancellationToken;

    type LiveFn = fn(
        mogitor_bin::modes::live::LiveOpts,
        CancellationToken,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>>;
    type HeadlessFn = fn(
        mogitor_bin::modes::headless::HeadlessOpts,
        CancellationToken,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>>;
    type ReplayFn = fn(
        mogitor_bin::modes::replay::ReplayOpts,
        CancellationToken,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>>;
    type AnalyzeFn = fn(
        mogitor_bin::modes::analyze::AnalyzeOpts,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>>;

    // Wrap each into a Pin<Box<...>>-returning fn pointer and hold them so
    // unused-binding lints don't fire. The cast is the actual check.
    let _live: LiveFn = |opts, c| Box::pin(mogitor_bin::modes::live::run(opts, c));
    let _headless: HeadlessFn = |opts, c| Box::pin(mogitor_bin::modes::headless::run(opts, c));
    let _replay: ReplayFn = |opts, c| Box::pin(mogitor_bin::modes::replay::run(opts, c));
    let _analyze: AnalyzeFn = |opts| Box::pin(mogitor_bin::modes::analyze::run(opts));

    // Construct each opts to exercise the public fields. PathBuf::new() is a
    // cheap stand-in; we never await the future, so values don't matter.
    let _l = mogitor_bin::modes::live::LiveOpts {
        roots: vec![PathBuf::new()],
        record: false,
        record_path: PathBuf::new(),
        tier2: mogitor_watch::Tier2Mode::Off,
        git_call_timeout: Duration::from_secs(1),
        git_global_concurrency: 1,
    };
    let _h = mogitor_bin::modes::headless::HeadlessOpts {
        roots: vec![PathBuf::new()],
        record_path: PathBuf::new(),
        tier2: mogitor_watch::Tier2Mode::Off,
        git_call_timeout: Duration::from_secs(1),
        git_global_concurrency: 1,
    };
    let _r = mogitor_bin::modes::replay::ReplayOpts { log: PathBuf::new() };
    let _a = mogitor_bin::modes::analyze::AnalyzeOpts { log: PathBuf::new() };
}
