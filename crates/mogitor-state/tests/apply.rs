//! Integration tests for `AppCore::apply`. These exercise the projection
//! end-to-end through the public API only — `apply` is the single allowed
//! mutator, so anything observable here is observable to a real consumer.
//!
//! Mono times are scripted via `Mono::now() + Duration::from_secs(n)` per
//! ARCHITECTURE.md non-negotiable #12 — wall time is on the event, monotonic
//! time is the caller's responsibility.

use std::path::{Path, PathBuf};
use std::time::Duration;

use mogitor_domain::{DiffStat, RepoId, Sha, Upstream, Wall, WtId, now_mono, now_wall};
use mogitor_event::{Event, EventKind};
use mogitor_state::{AppCore, ProjectionDelta};

fn wt_id() -> WtId {
    WtId::from_path(Path::new("/repos/alpha/main"))
}

fn repo_id() -> RepoId {
    RepoId::from_path(Path::new("/repos/alpha/.git"))
}

fn discovered_event(wall: Wall) -> Event {
    Event::new(
        wall,
        wt_id(),
        EventKind::WorktreeDiscovered {
            repo: repo_id(),
            toplevel: Some(PathBuf::from("/repos/alpha/main")),
            gitdir: PathBuf::from("/repos/alpha/.git/worktrees/main"),
            common_dir: PathBuf::from("/repos/alpha/.git"),
            is_bare: false,
            is_linked: false,
        },
    )
}

fn head_event(wall: Wall, sha_hex: &str, branch: &str, summary: &str) -> Event {
    Event::new(
        wall,
        wt_id(),
        EventKind::HeadMoved {
            sha: Sha::new(sha_hex.to_string()).unwrap(),
            branch: Some(branch.to_string()),
            summary: summary.to_string(),
            author: "alice".to_string(),
        },
    )
}

#[test]
fn discovered_inserts_worktree_with_correct_identity() {
    let mut core = AppCore::new();
    let t0 = now_mono();
    let wall = now_wall();

    let delta = core.apply(&discovered_event(wall), t0);

    assert_eq!(delta, ProjectionDelta::Added(wt_id()));
    let w = core.worktree(wt_id()).expect("worktree should be present");
    assert_eq!(w.id, wt_id());
    assert_eq!(w.repo, repo_id());
    assert_eq!(w.toplevel.as_deref(), Some(Path::new("/repos/alpha/main")));
    assert_eq!(w.gitdir, Path::new("/repos/alpha/.git/worktrees/main"));
    assert_eq!(w.common_dir, Path::new("/repos/alpha/.git"));
    assert!(!w.is_bare);
    assert!(!w.is_linked);

    // Repo aggregate is created and contains this worktree.
    let repo = core.repos().next().expect("repo aggregate should exist");
    assert_eq!(repo.id, repo_id());
    assert!(repo.worktrees.iter().any(|id| *id == wt_id()));
}

#[test]
fn head_moved_updates_head_branch_and_bumps_heat() {
    let mut core = AppCore::new();
    let t0 = now_mono();
    let wall = now_wall();

    core.apply(&discovered_event(wall), t0);

    let baseline = core.worktree(wt_id()).unwrap().heat.now(t0);
    assert!(baseline.abs() < 1e-9, "freshly-discovered heat should be 0");

    let t1 = t0 + Duration::from_secs(1);
    let delta = core.apply(
        &head_event(
            wall,
            "abcdef0123456789abcdef0123456789abcdef01",
            "main",
            "wire up apply()",
        ),
        t1,
    );

    assert_eq!(delta, ProjectionDelta::Updated(wt_id()));
    let w = core.worktree(wt_id()).unwrap();
    let head = w.head.as_ref().expect("head should be set");
    assert_eq!(head.sha.short(), "abcdef0");
    assert_eq!(head.summary, "wire up apply()");
    assert_eq!(head.author, "alice");
    assert_eq!(w.branch.as_deref(), Some("main"));

    // HeadMoved weight is 100; at the same instant heat reads ~100.
    let h = w.heat.now(t1);
    assert!((h - 100.0).abs() < 1e-6, "heat at t1 should be ~100, got {h}");
}

#[test]
fn forgotten_removes_worktree_and_drops_repo_when_empty() {
    let mut core = AppCore::new();
    let t0 = now_mono();
    let wall = now_wall();

    core.apply(&discovered_event(wall), t0);
    assert!(core.worktree(wt_id()).is_some());

    let forget = Event::new(wall, wt_id(), EventKind::WorktreeForgotten);
    let delta = core.apply(&forget, t0 + Duration::from_secs(1));

    assert_eq!(delta, ProjectionDelta::Forgotten(wt_id()));
    assert!(core.worktree(wt_id()).is_none());
    // Repo had only this worktree → should be gone too.
    assert_eq!(core.repos().count(), 0);
}

#[test]
fn forget_unknown_worktree_is_noop() {
    let mut core = AppCore::new();
    let t0 = now_mono();
    let wall = now_wall();

    let forget = Event::new(wall, wt_id(), EventKind::WorktreeForgotten);
    let delta = core.apply(&forget, t0);
    assert_eq!(delta, ProjectionDelta::Noop);
}

#[test]
fn re_applying_head_moved_does_not_double_add_beyond_heat_semantics() {
    // Heat::add at the same instant just stacks the weight (no decay term).
    // Two HeadMoved at the same Mono → ~200 heat. We assert exactly that, so
    // any future "double-counting" bug (e.g. accidentally adding via spark too)
    // would jolt this number.
    let mut core = AppCore::new();
    let t0 = now_mono();
    let wall = now_wall();

    core.apply(&discovered_event(wall), t0);
    let t1 = t0 + Duration::from_secs(1);
    core.apply(
        &head_event(
            wall,
            "abcdef0123456789abcdef0123456789abcdef01",
            "main",
            "first",
        ),
        t1,
    );
    core.apply(
        &head_event(
            wall,
            "fedcba9876543210fedcba9876543210fedcba98",
            "main",
            "second",
        ),
        t1,
    );

    let h = core.worktree(wt_id()).unwrap().heat.now(t1);
    assert!(
        (h - 200.0).abs() < 1e-6,
        "two HeadMoved at same instant should stack to ~200, got {h}"
    );
}

#[test]
fn full_sequence_produces_sensible_worktree() {
    let mut core = AppCore::new();
    let t0 = now_mono();
    let wall = now_wall();

    core.apply(&discovered_event(wall), t0);

    // diff stat
    let diff_evt = Event::new(
        wall,
        wt_id(),
        EventKind::DiffStatChanged {
            stat: DiffStat { files: 4, insertions: 22, deletions: 6 },
        },
    );
    core.apply(&diff_evt, t0 + Duration::from_secs(1));

    // upstream
    let up_evt = Event::new(
        wall,
        wt_id(),
        EventKind::UpstreamCounted {
            upstream: Upstream { ahead: 2, behind: 1 },
        },
    );
    core.apply(&up_evt, t0 + Duration::from_secs(2));

    // head moved
    core.apply(
        &head_event(
            wall,
            "0123456789abcdef0123456789abcdef01234567",
            "feature",
            "stack final",
        ),
        t0 + Duration::from_secs(3),
    );

    let w = core.worktree(wt_id()).unwrap();
    assert_eq!(w.branch.as_deref(), Some("feature"));
    assert_eq!(w.head.as_ref().unwrap().sha.short(), "0123456");
    assert_eq!(w.diff_stat, DiffStat { files: 4, insertions: 22, deletions: 6 });
    assert_eq!(w.upstream, Upstream { ahead: 2, behind: 1 });
    // last_event tracks the most recent event time.
    assert_eq!(w.last_event_at, t0 + Duration::from_secs(3));

    // Recent ring is newest-first, so first emitted is HeadMoved.
    let kinds: Vec<&EventKind> = core.recent().map(|e| &e.kind).collect();
    assert!(matches!(kinds[0], EventKind::HeadMoved { .. }));
    assert_eq!(kinds.len(), 4);
}

#[test]
fn noop_event_for_unknown_worktree() {
    // A HeadMoved that arrives before WorktreeDiscovered must not phantom-spawn
    // a Worktree with default identity fields.
    let mut core = AppCore::new();
    let t0 = now_mono();
    let wall = now_wall();

    let evt = head_event(
        wall,
        "abcdef0123456789abcdef0123456789abcdef01",
        "main",
        "orphan",
    );
    let delta = core.apply(&evt, t0);
    assert_eq!(delta, ProjectionDelta::Noop);
    assert!(core.worktree(wt_id()).is_none());
}

#[test]
fn recent_ring_is_bounded() {
    use mogitor_state::RECENT_CAPACITY;
    let mut core = AppCore::new();
    let t0 = now_mono();
    let wall = now_wall();
    core.apply(&discovered_event(wall), t0);

    // Fill the ring well past capacity.
    for _ in 0..(RECENT_CAPACITY + 50) {
        let e = Event::new(wall, wt_id(), EventKind::IndexChanged);
        core.apply(&e, t0 + Duration::from_secs(1));
    }

    assert_eq!(core.recent().count(), RECENT_CAPACITY);
}

#[test]
fn lock_changed_held_then_released() {
    use mogitor_domain::LockKind;
    let mut core = AppCore::new();
    let t0 = now_mono();
    let wall = now_wall();
    core.apply(&discovered_event(wall), t0);

    let held = Event::new(
        wall,
        wt_id(),
        EventKind::LockChanged { lock: LockKind::Index, held: true },
    );
    core.apply(&held, t0 + Duration::from_secs(1));
    assert_eq!(core.worktree(wt_id()).unwrap().locks.len(), 1);

    let released = Event::new(
        wall,
        wt_id(),
        EventKind::LockChanged { lock: LockKind::Index, held: false },
    );
    core.apply(&released, t0 + Duration::from_secs(2));
    assert_eq!(core.worktree(wt_id()).unwrap().locks.len(), 0);
}

#[test]
fn worktree_touched_flashes_without_ranking_heat() {
    // File-system touch batches are liveness, not ranking. A compiler or LSP
    // can read/touch many files; the row should pulse and spark, but not outrank
    // repos with canonical git activity like commits or index changes.
    let mut core = AppCore::new();
    let t0 = now_mono();
    let wall = now_wall();
    core.apply(&discovered_event(wall), t0);
    let last = core.worktree(wt_id()).unwrap().last_event_at;

    let paths: Vec<PathBuf> = (0..20).map(|i| PathBuf::from(format!("f{i}"))).collect();
    let e = Event::new(wall, wt_id(), EventKind::WorkTreeTouched { paths });
    let t1 = t0 + Duration::from_secs(1);
    core.apply(&e, t1);

    let w = core.worktree(wt_id()).unwrap();
    let h = w.heat.now(t1);
    assert!(h.abs() < 1e-6, "touches should not add ranking heat, got {h}");
    assert_eq!(w.last_event_at, t1);
    assert_ne!(w.last_event_at, last);
    assert_eq!(w.spark.iter().sum::<u32>(), 1);
}

#[test]
fn tick_is_noop_and_does_not_alter_worktree() {
    let mut core = AppCore::new();
    let t0 = now_mono();
    let wall = now_wall();
    core.apply(&discovered_event(wall), t0);
    let last = core.worktree(wt_id()).unwrap().last_event_at;

    let tick = Event::new(wall, wt_id(), EventKind::Tick);
    let delta = core.apply(&tick, t0 + Duration::from_secs(5));

    assert_eq!(delta, ProjectionDelta::Noop);
    // last_event_at is unchanged because Tick goes through the Noop path.
    assert_eq!(core.worktree(wt_id()).unwrap().last_event_at, last);
}
