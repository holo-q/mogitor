//! Roundtrip property: `events → recorder → file → replayer → events` is identity.
//!
//! Per ARCHITECTURE.md §10: this is the load-bearing test for `mogitor-store`.

use std::path::PathBuf;

use mogitor_domain::{DiffStat, RepoId, Sha, Upstream, WtId, now_wall};
use mogitor_event::{Event, EventKind};
use mogitor_store::{Recorder, Replayer};
use tempfile::TempDir;

fn sample_events() -> Vec<Event> {
    let wt = WtId::from_path(&PathBuf::from("/tmp/test-wt"));
    let repo = RepoId::from_path(&PathBuf::from("/tmp/test-repo"));
    let now = now_wall();

    vec![
        Event::new(
            now,
            wt,
            EventKind::WorktreeDiscovered {
                repo,
                toplevel: Some(PathBuf::from("/tmp/test-wt")),
                gitdir: PathBuf::from("/tmp/test-wt/.git"),
                common_dir: PathBuf::from("/tmp/test-wt/.git"),
                is_bare: false,
                is_linked: false,
            },
        ),
        Event::new(
            now,
            wt,
            EventKind::HeadMoved {
                sha: Sha::new("abcdef0123456789abcdef0123456789abcdef01").unwrap(),
                branch: Some("main".into()),
                summary: "init".into(),
                author: "tester".into(),
            },
        ),
        Event::new(
            now,
            wt,
            EventKind::DiffStatChanged {
                stat: DiffStat { files: 2, insertions: 9, deletions: 1 },
            },
        ),
        Event::new(
            now,
            wt,
            EventKind::UpstreamCounted {
                upstream: Upstream { ahead: 3, behind: 0 },
            },
        ),
        Event::new(now, wt, EventKind::IndexChanged),
    ]
}

#[tokio::test]
async fn roundtrip_is_identity() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("swarm.jsonl");

    let originals = sample_events();

    let mut rec = Recorder::open(&path).await.unwrap();
    for e in &originals {
        rec.write(e).await.unwrap();
    }
    drop(rec);

    let mut rep = Replayer::open(&path).await.unwrap();
    let mut readback = Vec::new();
    while let Some(e) = rep.next().await.unwrap() {
        readback.push(e);
    }

    assert_eq!(originals.len(), readback.len());
    for (a, b) in originals.iter().zip(readback.iter()) {
        assert_eq!(a, b);
    }
}

#[tokio::test]
async fn replayer_skips_blank_lines() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("with-blanks.jsonl");

    {
        let evs = sample_events();
        tokio::fs::write(
            &path,
            format!(
                "\n{}\n\n{}\n",
                serde_json::to_string(&evs[0]).unwrap(),
                serde_json::to_string(&evs[1]).unwrap()
            ),
        )
        .await
        .unwrap();
    }

    let mut rep = Replayer::open(&path).await.unwrap();
    let mut readback = Vec::new();
    while let Some(e) = rep.next().await.unwrap() {
        readback.push(e);
    }
    assert_eq!(readback.len(), 2);
}

#[tokio::test]
async fn schema_version_stamped() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("v.jsonl");

    let mut rec = Recorder::open(&path).await.unwrap();
    rec.write(&sample_events()[0]).await.unwrap();
    drop(rec);

    let line = tokio::fs::read_to_string(&path).await.unwrap();
    assert!(line.contains(r#""v":1"#), "expected version stamp, got: {line}");
}
