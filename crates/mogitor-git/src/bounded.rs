//! Concurrency-bounded wrapper around [`crate::Client`].
//!
//! ARCHITECTURE.md §9.1: "All shell git commands run with a per-call timeout
//! and bounded concurrency (per-worktree mutex + global semaphore = nproc)."
//!
//! Why both?
//! - **Per-cwd mutex** prevents two concurrent invocations against the same
//!   gitdir from racing on `index.lock`. Git itself is robust here, but our
//!   watcher would generate redundant work and noisy `LockChanged` flicker.
//! - **Global semaphore** bounds total concurrent forks across all worktrees,
//!   protecting the host from a thundering herd when many repos churn at once.
//!
//! Lock-acquisition order is **per-cwd lock first, then global permit**. This
//! prevents priority inversion: a task already holding a slow per-cwd lock
//! cannot be starved indefinitely by a flood of fresh tasks gobbling the
//! global semaphore.
//!
//! Direct use of `Client` outside this wrapper is a contract violation
//! (and is documented as such on `Client`'s module).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mogitor_domain::{DiffStat, RebaseState, Upstream};
use tokio::sync::{Mutex, Semaphore};

use crate::client::Client;
use crate::error::Error;
use crate::types::{HeadInfo, RevParseTriplet, StatusOutput, WorktreeListItem};

/// Concurrency-bounded git client. Cheap to clone (`Arc` internals).
#[derive(Clone)]
pub struct BoundedClient {
    inner: Client,
    global: Arc<Semaphore>,
    locks: Arc<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>>,
}

impl BoundedClient {
    /// Wrap `inner`, bounding global concurrency to `global_concurrency`.
    ///
    /// Pick `nproc` (or `num_cpus::get()`) as the default. A value of 0 is
    /// treated as 1 — `Semaphore::new(0)` would deadlock the first request.
    pub fn new(inner: Client, global_concurrency: usize) -> Self {
        let n = global_concurrency.max(1);
        Self {
            inner,
            global: Arc::new(Semaphore::new(n)),
            locks: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Borrow the inner client. Exposed for tests; production code should
    /// route every call through this wrapper's methods.
    pub fn inner(&self) -> &Client {
        &self.inner
    }

    pub async fn rev_parse(&self, cwd: &Path) -> Result<RevParseTriplet, Error> {
        self.run(cwd, |c, p| Box::pin(async move { c.rev_parse(p).await }))
            .await
    }

    pub async fn status_v2(&self, cwd: &Path) -> Result<StatusOutput, Error> {
        self.run(cwd, |c, p| Box::pin(async move { c.status_v2(p).await }))
            .await
    }

    pub async fn diff_shortstat(&self, cwd: &Path) -> Result<DiffStat, Error> {
        self.run(cwd, |c, p| Box::pin(async move { c.diff_shortstat(p).await }))
            .await
    }

    pub async fn upstream(&self, cwd: &Path) -> Result<Upstream, Error> {
        self.run(cwd, |c, p| Box::pin(async move { c.upstream(p).await }))
            .await
    }

    pub async fn worktree_list(&self, cwd: &Path) -> Result<Vec<WorktreeListItem>, Error> {
        self.run(cwd, |c, p| Box::pin(async move { c.worktree_list(p).await }))
            .await
    }

    pub async fn head(&self, cwd: &Path) -> Result<HeadInfo, Error> {
        self.run(cwd, |c, p| Box::pin(async move { c.head(p).await }))
            .await
    }

    pub async fn rebase_state(&self, gitdir: &Path) -> Result<RebaseState, Error> {
        self.run(gitdir, |c, p| Box::pin(async move { c.rebase_state(p).await }))
            .await
    }

    /// Acquire per-cwd mutex first (anti-priority-inversion), then a global
    /// permit, then run `f`. The global permit is dropped before the per-cwd
    /// guard, but order at release time doesn't matter.
    async fn run<'a, F, T>(&'a self, cwd: &'a Path, f: F) -> Result<T, Error>
    where
        F: for<'b> FnOnce(
            &'b Client,
            &'b Path,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<T, Error>> + Send + 'b>,
        >,
    {
        // Look up (or insert) the per-cwd mutex. We hold the `locks` map's
        // mutex only briefly to clone an `Arc<Mutex<()>>`; never across the
        // git invocation.
        let cwd_lock: Arc<Mutex<()>> = {
            let mut map = self.locks.lock().await;
            map.entry(cwd.to_path_buf())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        let _cwd_guard = cwd_lock.lock().await;
        // Acquire the global permit *after* the per-cwd lock. Reverse order
        // would let many tasks each hold a permit while waiting on the same
        // cwd lock, starving unrelated worktrees.
        let _permit = self
            .global
            .acquire()
            .await
            .expect("semaphore never closed");
        f(&self.inner, cwd).await
    }
}

impl std::fmt::Debug for BoundedClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoundedClient")
            .field("inner", &self.inner)
            .field(
                "global_permits",
                &self.global.available_permits(),
            )
            .finish()
    }
}
