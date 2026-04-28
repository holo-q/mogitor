//! Shared fixture: build a real git repo in a tempdir and produce a
//! `mogitor_git::Client` pointed at it.
//!
//! Used by both `client.rs` (per-method integration tests) and `bounded.rs`
//! (concurrency test). We shell out to the real `git` binary — the parsers
//! we're verifying must agree with the actual upstream output, not a mock.
//!
//! Each integration-test crate file (`client.rs`, `bounded.rs`) `mod`s this
//! file independently, so any single test crate sees only the symbols *it*
//! uses; the rest are flagged as dead code. `#[allow(dead_code)]` quiets
//! that without removing the helpers from the shared module.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use mogitor_git::Client;
use tempfile::TempDir;

pub struct Fixture {
    pub tmp: TempDir,
    pub client: Client,
}

impl Fixture {
    /// Create an empty initialised repo with one commit on `main`, identity
    /// configured, and a deterministic file content.
    pub fn fresh() -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let dir = tmp.path();

        run_in(dir, &["init", "--initial-branch=main"]);
        run_in(dir, &["config", "user.email", "test@example.com"]);
        run_in(dir, &["config", "user.name", "Test"]);
        // Commits don't auto-sign in CI hosts; force-disable to keep this
        // test deterministic on developer boxes that have signing on.
        run_in(dir, &["config", "commit.gpgsign", "false"]);
        std::fs::write(dir.join("README.md"), "hello\n").expect("write");
        run_in(dir, &["add", "README.md"]);
        run_in(dir, &["commit", "-m", "initial"]);

        let client = Client::new(Duration::from_secs(10));
        Fixture { tmp, client }
    }

    /// Create a bare repository (no working tree). Used to verify that
    /// `Client::rev_parse` survives the bare-repo case where
    /// `--show-toplevel` exits 128.
    pub fn fresh_bare() -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let dir = tmp.path();
        run_in(dir, &["init", "--bare", "--initial-branch=main"]);
        let client = Client::new(Duration::from_secs(10));
        Fixture { tmp, client }
    }

    pub fn path(&self) -> &Path {
        self.tmp.path()
    }

    /// Modify a file (causing an unstaged change) without committing.
    pub fn dirty_unstaged(&self) {
        std::fs::write(self.path().join("README.md"), "hello world\n").expect("write");
    }

    /// Create a brand-new staged file.
    pub fn dirty_staged(&self) {
        std::fs::write(self.path().join("new.rs"), "fn main(){}\n").expect("write");
        run_in(self.path(), &["add", "new.rs"]);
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

/// Skip helper: panics with a clear message if `git` is not on PATH, so
/// integration tests fail loudly on hostile build hosts rather than silently
/// passing without coverage.
pub fn ensure_git() {
    let r = Command::new("git").arg("--version").output();
    if r.is_err() || !r.unwrap().status.success() {
        panic!("`git` not on PATH; integration tests require it");
    }
}

/// Build an absolute path under the fixture for use as a non-existent cwd.
pub fn nonexistent_under(f: &Fixture) -> PathBuf {
    f.path().join("does-not-exist")
}
