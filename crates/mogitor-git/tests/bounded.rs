//! Concurrency tests for `mogitor_git::BoundedClient`.
//!
//! We don't try to *prove* mutex / semaphore semantics here (Tokio's own
//! tests cover that). Instead, we verify the wrapper composes correctly:
//! - many tasks against the same cwd all complete without panic or deadlock
//! - many tasks against distinct cwds complete in parallel
//! - the wrapper preserves typed error semantics (no double-wrapping)

mod fixture;

use std::sync::Arc;
use std::time::Duration;

use mogitor_git::{BoundedClient, Client};

use fixture::{ensure_git, Fixture};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_concurrent_calls_same_cwd() {
    ensure_git();
    let f = Fixture::fresh();
    let bc = Arc::new(BoundedClient::new(
        Client::new(Duration::from_secs(10)),
        4,
    ));

    let mut handles = Vec::new();
    for _ in 0..16 {
        let bc = bc.clone();
        let path = f.path().to_path_buf();
        handles.push(tokio::spawn(async move {
            bc.rev_parse(&path).await
        }));
    }
    for h in handles {
        let r = h.await.expect("join").expect("rev-parse");
        assert!(r.toplevel.is_some());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_concurrent_calls_distinct_cwds() {
    ensure_git();
    let fixtures: Vec<Fixture> = (0..4).map(|_| Fixture::fresh()).collect();
    let bc = Arc::new(BoundedClient::new(
        Client::new(Duration::from_secs(10)),
        2, // intentionally smaller than fixture count: forces queueing.
    ));

    let mut handles = Vec::new();
    for f in &fixtures {
        let bc = bc.clone();
        let path = f.path().to_path_buf();
        handles.push(tokio::spawn(async move {
            bc.status_v2(&path).await
        }));
    }
    for h in handles {
        let s = h.await.expect("join").expect("status");
        assert_eq!(s.branch.as_deref(), Some("main"));
    }
}

#[tokio::test]
async fn bounded_preserves_resolve_failed() {
    ensure_git();
    let f = Fixture::fresh();
    let bc = BoundedClient::new(Client::new(Duration::from_secs(5)), 2);
    let bogus = f.path().join("nope");
    match bc.rev_parse(&bogus).await {
        Err(mogitor_git::Error::ResolveFailed(p)) => assert_eq!(p, bogus),
        other => panic!("expected ResolveFailed, got {other:?}"),
    }
}
