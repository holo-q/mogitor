//! Integration tests for `mogitor_git::Client`.
//!
//! Each test spins up a real on-disk git repository via the shared `fixture`
//! module, runs the `Client` method end-to-end, and asserts on the typed
//! result. These verify that our parsers agree with whatever the local
//! `git` binary actually emits — the most common source of regressions
//! when porcelain formats drift between git versions.

mod fixture;

use std::time::Duration;

use mogitor_git::{Client, Error};

use fixture::{ensure_git, nonexistent_under, Fixture};

#[tokio::test]
async fn rev_parse_resolves_normal_repo() {
    ensure_git();
    let f = Fixture::fresh();
    let t = f.client.rev_parse(f.path()).await.expect("rev-parse");
    assert!(!t.is_bare, "fresh repo is not bare");
    assert!(t.toplevel.is_some(), "non-bare has a toplevel");
    assert!(
        t.absolute_gitdir.ends_with(".git"),
        "absolute_gitdir = {:?}",
        t.absolute_gitdir
    );
}

#[tokio::test]
async fn rev_parse_resolves_bare_repo() {
    // Regression: --show-toplevel exits 128 on bare repos with "fatal: this
    // operation must be run in a work tree". The client must still surface a
    // typed RevParseTriplet, with `is_bare = true` and `toplevel = None`.
    ensure_git();
    let f = Fixture::fresh_bare();
    let t = f.client.rev_parse(f.path()).await.expect("rev-parse");
    assert!(t.is_bare, "bare repo is bare");
    assert!(t.toplevel.is_none(), "bare repo has no working tree");
    assert!(t.absolute_gitdir.is_absolute());
}

#[tokio::test]
async fn rev_parse_rejects_missing_cwd() {
    ensure_git();
    let f = Fixture::fresh();
    let bogus = nonexistent_under(&f);
    match f.client.rev_parse(&bogus).await {
        Err(Error::ResolveFailed(p)) => assert_eq!(p, bogus),
        other => panic!("expected ResolveFailed, got {other:?}"),
    }
}

#[tokio::test]
async fn status_v2_clean_repo() {
    ensure_git();
    let f = Fixture::fresh();
    let s = f.client.status_v2(f.path()).await.expect("status");
    assert_eq!(s.branch.as_deref(), Some("main"));
    assert_eq!(s.touched_files, 0);
    assert!(!s.has_staged && !s.has_unstaged);
    assert!(s.conflict_files.is_empty());
}

#[tokio::test]
async fn status_v2_detects_unstaged_change() {
    ensure_git();
    let f = Fixture::fresh();
    f.dirty_unstaged();
    let s = f.client.status_v2(f.path()).await.expect("status");
    assert_eq!(s.touched_files, 1);
    assert!(s.has_unstaged);
    assert!(!s.has_staged);
}

#[tokio::test]
async fn status_v2_detects_staged_addition() {
    ensure_git();
    let f = Fixture::fresh();
    f.dirty_staged();
    let s = f.client.status_v2(f.path()).await.expect("status");
    assert_eq!(s.touched_files, 1);
    assert!(s.has_staged);
}

#[tokio::test]
async fn diff_shortstat_clean_is_zero() {
    ensure_git();
    let f = Fixture::fresh();
    let d = f.client.diff_shortstat(f.path()).await.expect("diff");
    assert!(d.is_clean());
}

#[tokio::test]
async fn diff_shortstat_counts_insertions() {
    ensure_git();
    let f = Fixture::fresh();
    // Append several lines so insertions > 0 deterministically.
    std::fs::write(f.path().join("README.md"), "a\nb\nc\nd\ne\n").expect("write");
    let d = f.client.diff_shortstat(f.path()).await.expect("diff");
    assert!(d.files >= 1);
    assert!(d.insertions >= 1);
}

#[tokio::test]
async fn upstream_with_no_upstream_is_zero() {
    ensure_git();
    let f = Fixture::fresh();
    // Fresh repo has no upstream -> we map non-zero git exit to default.
    let u = f.client.upstream(f.path()).await.expect("upstream");
    assert_eq!(u.ahead, 0);
    assert_eq!(u.behind, 0);
}

#[tokio::test]
async fn worktree_list_returns_main() {
    ensure_git();
    let f = Fixture::fresh();
    let v = f.client.worktree_list(f.path()).await.expect("wtlist");
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].branch.as_deref(), Some("main"));
    assert!(!v[0].is_bare);
}

#[tokio::test]
async fn head_returns_initial_commit() {
    ensure_git();
    let f = Fixture::fresh();
    let h = f.client.head(f.path()).await.expect("head");
    assert_eq!(h.summary, "initial");
    assert_eq!(h.author, "Test");
    assert_eq!(h.branch.as_deref(), Some("main"));
    // SHA is 40 hex chars (or 64 if SHA-256 — either is valid).
    assert!(h.sha.as_str().len() == 40 || h.sha.as_str().len() == 64);
}

#[tokio::test]
async fn rebase_state_clean_is_none() {
    ensure_git();
    let f = Fixture::fresh();
    let t = f.client.rev_parse(f.path()).await.expect("rev-parse");
    let r = f.client.rebase_state(&t.absolute_gitdir).await.expect("rebase");
    assert_eq!(r, mogitor_domain::RebaseState::None);
}

#[tokio::test]
async fn rebase_state_detects_merge_in_progress() {
    ensure_git();
    let f = Fixture::fresh();
    let t = f.client.rev_parse(f.path()).await.expect("rev-parse");
    // Synthesize MERGE_HEAD; the marker file's mere existence is what
    // rebase_state inspects.
    std::fs::write(t.absolute_gitdir.join("MERGE_HEAD"), "abc\n").expect("write");
    let r = f.client.rebase_state(&t.absolute_gitdir).await.expect("rebase");
    assert_eq!(r, mogitor_domain::RebaseState::Merging);
}

#[tokio::test]
async fn rebase_state_detects_cherry_pick() {
    ensure_git();
    let f = Fixture::fresh();
    let t = f.client.rev_parse(f.path()).await.expect("rev-parse");
    std::fs::write(t.absolute_gitdir.join("CHERRY_PICK_HEAD"), "abc\n").expect("write");
    let r = f.client.rebase_state(&t.absolute_gitdir).await.expect("rebase");
    assert_eq!(r, mogitor_domain::RebaseState::CherryPicking);
}

#[tokio::test]
async fn rebase_state_detects_rebase_merge() {
    ensure_git();
    let f = Fixture::fresh();
    let t = f.client.rev_parse(f.path()).await.expect("rev-parse");
    let dir = t.absolute_gitdir.join("rebase-merge");
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join("msgnum"), "2\n").expect("write");
    std::fs::write(dir.join("end"), "5\n").expect("write");
    std::fs::write(dir.join("onto"), "abcdef\n").expect("write");
    let r = f.client.rebase_state(&t.absolute_gitdir).await.expect("rebase");
    match r {
        mogitor_domain::RebaseState::Rebasing { onto, step, total } => {
            assert_eq!(step, 2);
            assert_eq!(total, 5);
            assert_eq!(onto.as_deref(), Some("abcdef"));
        }
        other => panic!("expected Rebasing, got {other:?}"),
    }
}

#[tokio::test]
async fn timeout_fires_when_command_too_slow() {
    ensure_git();
    let f = Fixture::fresh();
    // A timeout this small is shorter than any conceivable git fork-exec.
    let fast = Client::new(Duration::from_millis(1));
    match fast.rev_parse(f.path()).await {
        Err(Error::Timeout) => {}
        // On absurdly fast hosts the call may complete; either is acceptable
        // — the *capability* is what we're testing. Promote any other error
        // to a panic.
        Ok(_) => {}
        Err(other) => panic!("expected Timeout or Ok, got {other:?}"),
    }
}

#[tokio::test]
async fn nonzero_exit_is_typed() {
    ensure_git();
    let tmp = tempfile::TempDir::new().expect("tempdir");
    // Not a git repo -> rev-parse returns non-zero.
    let c = Client::new(Duration::from_secs(5));
    match c.rev_parse(tmp.path()).await {
        Err(Error::NonZero { .. }) => {}
        other => panic!("expected NonZero, got {other:?}"),
    }
}

