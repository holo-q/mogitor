//! Async git invocation. Wraps [`crate::parse`].
//!
//! # Non-negotiables (compile-time-checkable via [`run_git`])
//! - Every git invocation prepends `--no-optional-locks` (ARCHITECTURE.md §9.2)
//!   so reads don't trigger writes that the Tier-1 watcher would feedback-loop on.
//! - Every git invocation runs under a [`tokio::time::timeout`] (ARCHITECTURE.md §9.1).
//! - `LANG=C LC_ALL=C` are set on every invocation for deterministic output.
//! - The `cwd` must exist; we refuse to spawn otherwise (typed
//!   [`crate::Error::ResolveFailed`]).
//!
//! Direct use of [`Client`] outside [`crate::bounded::BoundedClient`] is a
//! contract violation: the watcher's per-worktree mutex + global semaphore
//! is required for healthy concurrency. This is documented, not enforced;
//! the type sits behind `pub` because tests need to construct it directly.

use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

use mogitor_domain::{DiffStat, RebaseState, Upstream};
use tokio::process::Command;
use tokio::time::timeout;
use tracing::trace;

use crate::error::Error;
use crate::parse;
use crate::types::{HeadInfo, RevParseTriplet, StatusOutput, WorktreeListItem};

/// Async git client. Cheap to clone (`Duration` only).
#[derive(Clone, Debug)]
pub struct Client {
    timeout: Duration,
}

impl Client {
    /// Construct with the given per-call timeout.
    ///
    /// A 2-5s timeout is appropriate for a watcher on a healthy local repo;
    /// raise it for hosts on slow filesystems (NFS, sshfs).
    pub fn new(timeout: Duration) -> Self {
        Self { timeout }
    }

    /// Effective timeout for one git invocation.
    pub fn call_timeout(&self) -> Duration {
        self.timeout
    }

    /// Resolve `cwd` into the worktree triplet (ARCHITECTURE.md §8).
    ///
    /// Issued as two invocations because `--show-toplevel` exits 128 on bare
    /// repos with "fatal: this operation must be run in a work tree", which
    /// would otherwise poison the whole call. The first three flags always
    /// succeed in any git directory; the second invocation is tolerant of the
    /// bare-repo non-zero exit, in which case the parser sees no toplevel line
    /// and yields `toplevel: None`.
    pub async fn rev_parse(&self, cwd: &Path) -> Result<RevParseTriplet, Error> {
        let head_out = run_git(
            cwd,
            self.timeout,
            &[
                "rev-parse",
                "--absolute-git-dir",
                "--git-common-dir",
                "--is-bare-repository",
            ],
        )
        .await?;
        let combined = match run_git(
            cwd,
            self.timeout,
            &["rev-parse", "--show-toplevel"],
        )
        .await
        {
            Ok(top) => format!("{head_out}{top}"),
            Err(Error::NonZero { .. }) => head_out,
            Err(e) => return Err(e),
        };
        Ok(parse::rev_parse_triplet(&combined)?)
    }

    /// Capture porcelain v2 status with the branch header, NUL-separated.
    pub async fn status_v2(&self, cwd: &Path) -> Result<StatusOutput, Error> {
        let out = run_git(
            cwd,
            self.timeout,
            &[
                "status",
                "--porcelain=v2",
                "-z",
                "--branch",
                "--untracked-files=no",
            ],
        )
        .await?;
        Ok(parse::status_v2(&out)?)
    }

    /// Worktree-vs-HEAD diff as `(files, insertions, deletions)`.
    pub async fn diff_shortstat(&self, cwd: &Path) -> Result<DiffStat, Error> {
        let out = run_git(cwd, self.timeout, &["diff", "--shortstat", "HEAD"]).await?;
        Ok(parse::diff_shortstat(&out))
    }

    /// Ahead/behind relative to the configured upstream.
    ///
    /// If there is no upstream configured (`@{u}` resolution fails), git
    /// exits non-zero — we map that to the zero `Upstream` rather than an
    /// error, matching the composer's contract that "no upstream" is a
    /// normal steady state, not a failure mode.
    pub async fn upstream(&self, cwd: &Path) -> Result<Upstream, Error> {
        let result = run_git(
            cwd,
            self.timeout,
            &["rev-list", "--left-right", "--count", "@{u}...HEAD"],
        )
        .await;
        match result {
            Ok(out) => Ok(parse::rev_list_count(&out)?),
            Err(Error::NonZero { .. }) => Ok(Upstream::default()),
            Err(e) => Err(e),
        }
    }

    /// Enumerate worktrees of the repository hosting `cwd`.
    pub async fn worktree_list(&self, cwd: &Path) -> Result<Vec<WorktreeListItem>, Error> {
        let out = run_git(cwd, self.timeout, &["worktree", "list", "--porcelain"]).await?;
        Ok(parse::worktree_list(&out)?)
    }

    /// HEAD commit info (sha, author, committer date, subject) plus the
    /// current branch name. The committer date is the load-bearing field
    /// for ranking — see `HeadInfo::committer_when`.
    pub async fn head(&self, cwd: &Path) -> Result<HeadInfo, Error> {
        let log_out = run_git(
            cwd,
            self.timeout,
            &["log", "-1", "--format=%H%x09%an%x09%cI%x09%s", "--no-color"],
        )
        .await?;
        // Branch via a separate rev-parse — detached HEAD prints "HEAD".
        let branch_raw = run_git(
            cwd,
            self.timeout,
            &["rev-parse", "--abbrev-ref", "HEAD"],
        )
        .await?;
        let branch_str = branch_raw.trim();
        let branch = if branch_str.is_empty() || branch_str == "HEAD" {
            None
        } else {
            Some(branch_str.to_owned())
        };
        Ok(parse::head_info(&log_out, branch)?)
    }

    /// Inspect on-disk markers in `gitdir` to classify any in-progress
    /// merge / rebase / cherry-pick / revert / bisect.
    ///
    /// This is the one method that *stats the filesystem directly* rather
    /// than shelling out — explicitly permitted because the markers ARE git
    /// state, written by git itself; reading them is no different from
    /// reading `HEAD`. It also lets the watcher consult this method without
    /// paying a fork-exec on every inotify wake.
    pub async fn rebase_state(&self, gitdir: &Path) -> Result<RebaseState, Error> {
        if !tokio::fs::try_exists(gitdir)
            .await
            .map_err(Error::Io)?
        {
            return Err(Error::ResolveFailed(gitdir.to_owned()));
        }

        let merge_dir = gitdir.join("rebase-merge");
        let apply_dir = gitdir.join("rebase-apply");
        if tokio::fs::try_exists(&merge_dir).await.map_err(Error::Io)? {
            return Ok(read_rebase_progress(&merge_dir).await);
        }
        if tokio::fs::try_exists(&apply_dir).await.map_err(Error::Io)? {
            return Ok(read_rebase_progress(&apply_dir).await);
        }
        if tokio::fs::try_exists(gitdir.join("CHERRY_PICK_HEAD"))
            .await
            .map_err(Error::Io)?
        {
            return Ok(RebaseState::CherryPicking);
        }
        if tokio::fs::try_exists(gitdir.join("REVERT_HEAD"))
            .await
            .map_err(Error::Io)?
        {
            return Ok(RebaseState::Reverting);
        }
        if tokio::fs::try_exists(gitdir.join("BISECT_LOG"))
            .await
            .map_err(Error::Io)?
        {
            return Ok(RebaseState::Bisecting);
        }
        if tokio::fs::try_exists(gitdir.join("MERGE_HEAD"))
            .await
            .map_err(Error::Io)?
        {
            return Ok(RebaseState::Merging);
        }
        Ok(RebaseState::None)
    }
}

/// Read the `msgnum`/`end`/`onto` files inside a rebase progress dir.
/// Best-effort: any failure produces the un-parameterised `Rebasing` variant
/// rather than an error — the rebase is in progress regardless.
async fn read_rebase_progress(dir: &Path) -> RebaseState {
    let step = tokio::fs::read_to_string(dir.join("msgnum"))
        .await
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    let total = tokio::fs::read_to_string(dir.join("end"))
        .await
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    let onto = tokio::fs::read_to_string(dir.join("onto"))
        .await
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    RebaseState::Rebasing { onto, step, total }
}

/// Single chokepoint for every git invocation in the crate.
///
/// Builds argv with `--no-optional-locks` *prepended* (impossible to forget),
/// applies `LANG=C LC_ALL=C`, runs under [`tokio::time::timeout`], captures
/// stdout/stderr, and converts non-zero / killed-by-signal exits into typed
/// errors.
async fn run_git(cwd: &Path, time_limit: Duration, args: &[&str]) -> Result<String, Error> {
    if !tokio::fs::try_exists(cwd).await.map_err(Error::Io)? {
        return Err(Error::ResolveFailed(cwd.to_owned()));
    }

    let mut cmd = Command::new("git");
    cmd.arg("--no-optional-locks");
    for a in args {
        cmd.arg(OsStr::new(a));
    }
    cmd.current_dir(cwd)
        .env("LANG", "C")
        .env("LC_ALL", "C")
        // Don't inherit a TTY — paged output would deadlock us.
        .env("GIT_PAGER", "cat")
        .env("PAGER", "cat")
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    trace!(cwd = %cwd.display(), ?args, "git invocation");

    let fut = async {
        let output = cmd.output().await.map_err(Error::Spawn)?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            return Err(Error::NonZero {
                stderr,
                code: output.status.code(),
            });
        }
        // git output may be valid bytes that aren't UTF-8 (rare, but possible
        // on filenames). Lossy is acceptable here: parsers don't need byte
        // perfection, and `--porcelain=v2 -z` keeps NUL bytes intact through
        // lossy conversion (NUL is a valid UTF-8 byte).
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    };

    match timeout(time_limit, fut).await {
        Ok(res) => res,
        Err(_) => Err(Error::Timeout),
    }
}

