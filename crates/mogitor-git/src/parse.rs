//! Pure parsers for git CLI output.
//!
//! No I/O, no async, no tokio. Every function in this module is a fixture-target:
//! given a `&str` (or `&[u8]` where NUL-separated output demands it), produce
//! a typed view.
//!
//! # Invariants enforced here
//! - `rev_parse_triplet` returns `toplevel = None` when the fourth line is empty
//!   (bare repositories suppress `--show-toplevel`).
//! - `status_v2` reads NUL-separated entries and treats `(detached)` in the
//!   `# branch.head` header as detached HEAD (`branch = None`).
//! - `rev_list_count` accepts the `--left-right --count @{u}...HEAD` shape:
//!   the *first* integer is `behind`, the *second* is `ahead`.
//!   (The composer asks "how far behind upstream are we, how far ahead?";
//!   `--left-right` puts upstream-only on the left, HEAD-only on the right.)
//! - `worktree_list` paragraph blocks are separated by blank lines; flags
//!   (`bare`, `locked`, `detached`) are bare-key lines without a value.
//! - `head_info` mirrors `--format=%H%x09%an%x09%s --no-color` exactly.
//!
//! All error paths produce typed [`ParseError`] — no string returns, no panics.

use std::path::PathBuf;

use mogitor_domain::{DiffStat, Sha, Upstream};

use crate::error::ParseError;
use crate::types::{HeadInfo, RevParseTriplet, StatusOutput, WorktreeListItem};

// ─── rev-parse triplet ──────────────────────────────────────────────────────

/// Parse the four-line output of
/// `git rev-parse --absolute-git-dir --git-common-dir --is-bare-repository --show-toplevel`.
///
/// Lines arrive in the order requested. The fourth line is empty for bare
/// repositories — we map the empty string to `toplevel = None`.
pub fn rev_parse_triplet(stdout: &str) -> Result<RevParseTriplet, ParseError> {
    let mut lines = stdout.lines();
    let absolute_gitdir = lines
        .next()
        .ok_or(ParseError::MissingLine("absolute-git-dir"))?;
    let git_common_dir = lines
        .next()
        .ok_or(ParseError::MissingLine("git-common-dir"))?;
    let is_bare_raw = lines
        .next()
        .ok_or(ParseError::MissingLine("is-bare-repository"))?;
    // `--show-toplevel` prints an empty trailing line for bare repos rather
    // than omitting it. We tolerate either: if the line is missing or empty,
    // the working tree is None.
    let toplevel_raw = lines.next().unwrap_or("");

    let is_bare = match is_bare_raw {
        "true" => true,
        "false" => false,
        other => {
            return Err(ParseError::BadBool {
                field: "is-bare-repository",
                value: other.to_owned(),
            });
        }
    };

    let toplevel = if toplevel_raw.is_empty() {
        None
    } else {
        Some(PathBuf::from(toplevel_raw))
    };

    Ok(RevParseTriplet {
        absolute_gitdir: PathBuf::from(absolute_gitdir),
        git_common_dir: PathBuf::from(git_common_dir),
        toplevel,
        is_bare,
    })
}

// ─── status --porcelain=v2 -z --branch --untracked-files=no ─────────────────

/// Parse `git status --porcelain=v2 -z --branch --untracked-files=no`.
///
/// The `-z` flag separates entries with NUL bytes (no newlines). `--branch`
/// adds `# branch.*` headers at the top, also NUL-terminated.
///
/// Header lines we care about:
/// - `# branch.head <name>` — the current branch name, or the literal
///   `(detached)` for a detached HEAD.
/// - `# branch.ab +<ahead> -<behind>` — only emitted when an upstream is
///   configured. We don't surface ahead/behind here (that's `rev_list_count`'s
///   job); the header is tolerated and ignored.
///
/// Entry lines:
/// - `1 XY ...` ordinary changed entry
/// - `2 XY ... <orig>\0<dest>` rename/copy — uses an extra NUL for the source
/// - `u XY ... <path>` unmerged entry (conflict)
/// - `? <path>` untracked entry (we still count it as a touched file)
///
/// `XY` is a two-char tag: `X` is the index status, `Y` is the worktree
/// status. We mark `has_staged` / `has_unstaged` when either is non-`.`.
pub fn status_v2(stdout: &str) -> Result<StatusOutput, ParseError> {
    let mut out = StatusOutput::default();

    // Status v2 with -z is NUL-separated. We tolerate input that the caller
    // converted via from_utf8_lossy by accepting &str — the byte structure is
    // preserved (NUL is a valid UTF-8 byte).
    let mut chunks = stdout.split('\0').peekable();

    while let Some(raw) = chunks.next() {
        if raw.is_empty() {
            // Trailing NUL after the final entry produces an empty tail chunk.
            continue;
        }
        let bytes = raw.as_bytes();
        match bytes[0] {
            b'#' => parse_branch_header(raw, &mut out)?,
            b'1' => parse_one_entry(raw, &mut out)?,
            b'2' => {
                parse_one_entry(raw, &mut out)?;
                // Rename/copy: the original path is the *next* NUL-separated
                // chunk. Consume it so subsequent iterations don't mistake
                // it for a fresh entry.
                let _orig = chunks.next();
                out.touched_files = out.touched_files.saturating_add(0);
            }
            b'u' => parse_unmerged_entry(raw, &mut out)?,
            b'?' => {
                // `--untracked-files=no` should suppress these, but if a
                // caller forgets the flag we still want a sane count.
                out.touched_files = out.touched_files.saturating_add(1);
            }
            b'!' => {
                // ignored entries — suppressed by default; tolerate if present.
            }
            _ => {
                return Err(ParseError::Unexpected {
                    field: "status entry",
                    line: raw.to_owned(),
                });
            }
        }
    }

    Ok(out)
}

fn parse_branch_header(line: &str, out: &mut StatusOutput) -> Result<(), ParseError> {
    // Format: "# branch.head main"  or  "# branch.head (detached)"
    let rest = line.strip_prefix("# ").ok_or(ParseError::Unexpected {
        field: "branch header",
        line: line.to_owned(),
    })?;
    let mut parts = rest.splitn(2, ' ');
    let key = parts.next().unwrap_or("");
    let value = parts.next().unwrap_or("");
    match key {
        "branch.head" => {
            // Detached HEAD prints the literal "(detached)"; an empty value
            // shouldn't occur from real git but we treat it as detached for
            // robustness.
            out.branch = if value == "(detached)" || value.is_empty() {
                None
            } else {
                Some(value.to_owned())
            };
        }
        "branch.oid" | "branch.upstream" | "branch.ab" => {
            // Tolerate; not surfaced here.
        }
        _ => {
            // Forward-compat: future headers shouldn't break parsing.
        }
    }
    Ok(())
}

fn parse_one_entry(line: &str, out: &mut StatusOutput) -> Result<(), ParseError> {
    // "1 XY sub ... <path>"   -> we only need XY
    let mut fields = line.splitn(3, ' ');
    let _tag = fields.next();
    let xy = fields.next().ok_or(ParseError::Unexpected {
        field: "status xy",
        line: line.to_owned(),
    })?;
    out.touched_files = out.touched_files.saturating_add(1);
    set_staged_unstaged(xy, out);
    Ok(())
}

fn parse_unmerged_entry(line: &str, out: &mut StatusOutput) -> Result<(), ParseError> {
    // "u XY sub m1 m2 m3 mW h1 h2 h3 path"
    // We want the trailing path. Split off the *last* whitespace-delimited
    // field.
    let path = line.rsplit(' ').next().ok_or(ParseError::Unexpected {
        field: "unmerged path",
        line: line.to_owned(),
    })?;
    out.conflict_files.push(PathBuf::from(path));
    out.touched_files = out.touched_files.saturating_add(1);
    // Conflicts always count as both staged and unstaged.
    out.has_staged = true;
    out.has_unstaged = true;
    Ok(())
}

fn set_staged_unstaged(xy: &str, out: &mut StatusOutput) {
    let bytes = xy.as_bytes();
    if bytes.len() == 2 {
        if bytes[0] != b'.' {
            out.has_staged = true;
        }
        if bytes[1] != b'.' {
            out.has_unstaged = true;
        }
    }
}

// ─── diff --shortstat ───────────────────────────────────────────────────────

/// Parse the single-line output of `git diff --shortstat`, e.g.
/// ` 3 files changed, 12 insertions(+), 4 deletions(-)`.
///
/// Empty input means "no diff" — returns the zero `DiffStat`.
/// Any of the three counters can be omitted (e.g. an insertions-only commit
/// won't print "0 deletions"); missing counters default to zero.
pub fn diff_shortstat(stdout: &str) -> DiffStat {
    let line = stdout.trim();
    if line.is_empty() {
        return DiffStat::default();
    }

    let mut stat = DiffStat::default();
    for part in line.split(',') {
        let part = part.trim();
        // " 3 files changed" / "12 insertions(+)" / "4 deletions(-)"
        let n_str: String = part
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        let n: u32 = n_str.parse().unwrap_or(0);
        if part.contains("file") {
            stat.files = n;
        } else if part.contains("insert") {
            stat.insertions = n;
        } else if part.contains("delet") {
            stat.deletions = n;
        }
    }
    stat
}

// ─── rev-list --left-right --count @{u}...HEAD ──────────────────────────────

/// Parse `git rev-list --left-right --count @{u}...HEAD`.
///
/// Output: `<behind>\t<ahead>\n` (a single line, two tab-separated integers).
///
/// `--left-right` counts commits on each side of the symmetric difference.
/// Because we put `@{u}` on the left and `HEAD` on the right, the left number
/// is "commits in upstream not in HEAD" = behind, and the right is "commits
/// in HEAD not in upstream" = ahead.
pub fn rev_list_count(stdout: &str) -> Result<Upstream, ParseError> {
    let line = stdout.trim();
    if line.is_empty() {
        return Err(ParseError::MissingLine("rev-list count"));
    }
    let mut parts = line.split('\t');
    let behind = parts
        .next()
        .ok_or(ParseError::MissingLine("rev-list behind"))?
        .trim();
    let ahead = parts
        .next()
        .ok_or(ParseError::MissingLine("rev-list ahead"))?
        .trim();
    let behind: u32 = behind.parse().map_err(|e: std::num::ParseIntError| ParseError::BadField {
        field: "behind",
        reason: e.to_string(),
    })?;
    let ahead: u32 = ahead.parse().map_err(|e: std::num::ParseIntError| ParseError::BadField {
        field: "ahead",
        reason: e.to_string(),
    })?;
    Ok(Upstream { ahead, behind })
}

// ─── worktree list --porcelain ──────────────────────────────────────────────

/// Parse `git worktree list --porcelain`.
///
/// Each worktree is a paragraph of `key [value]` lines, blocks separated by
/// blank lines:
///
/// ```text
/// worktree /path/to/main
/// HEAD <sha>
/// branch refs/heads/main
///
/// worktree /path/to/feature
/// HEAD <sha>
/// detached
/// locked   (optional, may include reason after a tab)
/// ```
///
/// `bare` is a bare-key line. `locked` may be bare or carry a reason on the
/// same line — we treat its mere presence as `is_locked = true`.
pub fn worktree_list(stdout: &str) -> Result<Vec<WorktreeListItem>, ParseError> {
    let mut out = Vec::new();
    let mut current: Option<PartialWorktree> = None;

    for raw in stdout.lines() {
        let line = raw.trim_end();
        if line.is_empty() {
            if let Some(pw) = current.take() {
                out.push(pw.finish()?);
            }
            continue;
        }
        let pw = current.get_or_insert_with(PartialWorktree::default);
        // Each line is "key" or "key value". Split once on the first space.
        let (key, value) = match line.split_once(' ') {
            Some((k, v)) => (k, v),
            None => (line, ""),
        };
        match key {
            "worktree" => pw.path = Some(PathBuf::from(value)),
            "HEAD" => {
                pw.head = Some(Sha::new(value.to_owned()).map_err(|e| ParseError::BadSha {
                    value: value.to_owned(),
                    reason: e.to_string(),
                })?);
            }
            "branch" => {
                // "branch refs/heads/main" → "main"
                let short = value
                    .strip_prefix("refs/heads/")
                    .unwrap_or(value)
                    .to_owned();
                pw.branch = Some(short);
            }
            "bare" => pw.is_bare = true,
            "detached" => pw.is_detached = true,
            "locked" => pw.is_locked = true,
            "prunable" => { /* tolerated, not surfaced */ }
            _ => { /* forward-compat */ }
        }
    }
    if let Some(pw) = current.take() {
        out.push(pw.finish()?);
    }
    Ok(out)
}

#[derive(Default)]
struct PartialWorktree {
    path: Option<PathBuf>,
    head: Option<Sha>,
    branch: Option<String>,
    is_bare: bool,
    is_locked: bool,
    is_detached: bool,
}

impl PartialWorktree {
    fn finish(self) -> Result<WorktreeListItem, ParseError> {
        let path = self.path.ok_or(ParseError::MissingLine("worktree"))?;
        Ok(WorktreeListItem {
            path,
            head: self.head,
            branch: self.branch,
            is_bare: self.is_bare,
            is_locked: self.is_locked,
            is_detached: self.is_detached,
        })
    }
}

// ─── head info ──────────────────────────────────────────────────────────────

/// Parse `git log -1 --format=%H%x09%an%x09%cI%x09%s --no-color`.
///
/// Four tab-separated fields: SHA, author name, committer date (strict
/// ISO-8601 / RFC3339), subject. The committer date is load-bearing: the
/// state projection uses it as the `HeadMoved` event's wall time so heat
/// decay reflects when the commit *actually* happened, not when mogitor
/// noticed it.
///
/// The branch is supplied by the caller (from a separate
/// `git rev-parse --abbrev-ref HEAD` call); detached HEAD → `None`.
pub fn head_info(show_stdout: &str, branch: Option<String>) -> Result<HeadInfo, ParseError> {
    let line = show_stdout
        .lines()
        .next()
        .ok_or(ParseError::MissingLine("head log"))?;
    let mut parts = line.splitn(4, '\t');
    let sha_raw = parts.next().ok_or(ParseError::MissingLine("head sha"))?;
    let author = parts
        .next()
        .ok_or(ParseError::MissingLine("head author"))?
        .to_owned();
    let when_raw = parts
        .next()
        .ok_or(ParseError::MissingLine("head committer date"))?;
    let summary = parts.next().unwrap_or("").to_owned();
    let sha = Sha::new(sha_raw.to_owned()).map_err(|e| ParseError::BadSha {
        value: sha_raw.to_owned(),
        reason: e.to_string(),
    })?;
    let committer_when = time::OffsetDateTime::parse(
        when_raw,
        &time::format_description::well_known::Rfc3339,
    )
    .map_err(|e| ParseError::BadField {
        field: "committer-date",
        reason: format!("{e} (value={when_raw:?})"),
    })?;
    Ok(HeadInfo {
        sha,
        branch,
        committer_when,
        summary,
        author,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── rev-parse triplet ────────────────────────────────────────────────

    #[test]
    fn rev_parse_triplet_normal_repo() {
        let out = "/home/me/repo/.git\n/home/me/repo/.git\nfalse\n/home/me/repo\n";
        let t = rev_parse_triplet(out).unwrap();
        assert_eq!(t.absolute_gitdir, PathBuf::from("/home/me/repo/.git"));
        assert_eq!(t.git_common_dir, PathBuf::from("/home/me/repo/.git"));
        assert!(!t.is_bare);
        assert_eq!(t.toplevel, Some(PathBuf::from("/home/me/repo")));
    }

    #[test]
    fn rev_parse_triplet_bare_repo() {
        // bare repos: --show-toplevel emits an empty line.
        let out = "/srv/git/foo.git\n/srv/git/foo.git\ntrue\n\n";
        let t = rev_parse_triplet(out).unwrap();
        assert!(t.is_bare);
        assert_eq!(t.toplevel, None);
    }

    #[test]
    fn rev_parse_triplet_linked_worktree() {
        // linked worktree: gitdir is per-worktree, common-dir points back.
        let out = "/repo/.git/worktrees/feature\n/repo/.git\nfalse\n/repo-wt/feature\n";
        let t = rev_parse_triplet(out).unwrap();
        assert_eq!(t.absolute_gitdir, PathBuf::from("/repo/.git/worktrees/feature"));
        assert_eq!(t.git_common_dir, PathBuf::from("/repo/.git"));
        assert_eq!(t.toplevel, Some(PathBuf::from("/repo-wt/feature")));
    }

    #[test]
    fn rev_parse_triplet_bad_bool() {
        let out = "/g\n/g\nmaybe\n/r\n";
        assert!(matches!(rev_parse_triplet(out), Err(ParseError::BadBool { .. })));
    }

    // ── status v2 ────────────────────────────────────────────────────────

    #[test]
    fn status_v2_clean_repo() {
        let out = "# branch.oid abcd\0# branch.head main\0";
        let s = status_v2(out).unwrap();
        assert_eq!(s.branch.as_deref(), Some("main"));
        assert_eq!(s.touched_files, 0);
        assert!(!s.has_staged);
        assert!(!s.has_unstaged);
        assert!(s.conflict_files.is_empty());
    }

    #[test]
    fn status_v2_detached_head() {
        let out = "# branch.head (detached)\0";
        let s = status_v2(out).unwrap();
        assert_eq!(s.branch, None);
    }

    #[test]
    fn status_v2_modified_unstaged() {
        // 1 .M N... 100644 100644 100644 abc def src/lib.rs
        let out = "# branch.head main\0\
                   1 .M N... 100644 100644 100644 abcd1234 abcd1234 src/lib.rs\0";
        let s = status_v2(out).unwrap();
        assert_eq!(s.touched_files, 1);
        assert!(!s.has_staged);
        assert!(s.has_unstaged);
    }

    #[test]
    fn status_v2_staged_only() {
        let out = "# branch.head main\0\
                   1 M. N... 100644 100644 100644 abcd1234 abcd1234 src/lib.rs\0";
        let s = status_v2(out).unwrap();
        assert!(s.has_staged);
        assert!(!s.has_unstaged);
    }

    #[test]
    fn status_v2_rename_consumes_orig_path() {
        // rename: "2 XY ... new_path\0orig_path"
        let out = "# branch.head main\0\
                   2 R. N... 100644 100644 100644 abcd ef01 R100 new.rs\0\
                   old.rs\0";
        let s = status_v2(out).unwrap();
        // We count the rename as one touched entry, and the orig-path chunk
        // must NOT be misread as a fresh entry (which would error or double-count).
        assert_eq!(s.touched_files, 1);
        assert!(s.has_staged);
    }

    #[test]
    fn status_v2_unmerged_entry() {
        let out = "# branch.head main\0\
                   u UU N... 100644 100644 100644 100644 a b c src/conflict.rs\0";
        let s = status_v2(out).unwrap();
        assert_eq!(s.conflict_files, vec![PathBuf::from("src/conflict.rs")]);
        assert_eq!(s.touched_files, 1);
        assert!(s.has_staged);
        assert!(s.has_unstaged);
    }

    // ── diff shortstat ───────────────────────────────────────────────────

    #[test]
    fn diff_shortstat_full() {
        let s = diff_shortstat(" 3 files changed, 12 insertions(+), 4 deletions(-)\n");
        assert_eq!(s.files, 3);
        assert_eq!(s.insertions, 12);
        assert_eq!(s.deletions, 4);
    }

    #[test]
    fn diff_shortstat_empty_means_clean() {
        let s = diff_shortstat("");
        assert!(s.is_clean());
    }

    #[test]
    fn diff_shortstat_insertions_only() {
        let s = diff_shortstat(" 1 file changed, 5 insertions(+)\n");
        assert_eq!(s.files, 1);
        assert_eq!(s.insertions, 5);
        assert_eq!(s.deletions, 0);
    }

    #[test]
    fn diff_shortstat_deletions_only() {
        let s = diff_shortstat(" 2 files changed, 9 deletions(-)\n");
        assert_eq!(s.files, 2);
        assert_eq!(s.insertions, 0);
        assert_eq!(s.deletions, 9);
    }

    // ── rev-list count ───────────────────────────────────────────────────

    #[test]
    fn rev_list_count_behind_then_ahead() {
        // Left = upstream-only (behind), Right = HEAD-only (ahead).
        let u = rev_list_count("2\t5\n").unwrap();
        assert_eq!(u.behind, 2);
        assert_eq!(u.ahead, 5);
    }

    #[test]
    fn rev_list_count_zero() {
        let u = rev_list_count("0\t0\n").unwrap();
        assert_eq!(u.ahead, 0);
        assert_eq!(u.behind, 0);
    }

    #[test]
    fn rev_list_count_bad() {
        assert!(rev_list_count("\n").is_err());
        assert!(rev_list_count("nope\toops\n").is_err());
    }

    // ── worktree list ────────────────────────────────────────────────────

    #[test]
    fn worktree_list_two_worktrees() {
        let out = "\
worktree /repo
HEAD abcdef0123456789abcdef0123456789abcdef01
branch refs/heads/main

worktree /repo-wt/feat
HEAD 1234567890abcdef1234567890abcdef12345678
detached
locked

";
        let v = worktree_list(out).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].path, PathBuf::from("/repo"));
        assert_eq!(v[0].branch.as_deref(), Some("main"));
        assert!(!v[0].is_detached);
        assert!(!v[0].is_locked);
        assert_eq!(v[1].path, PathBuf::from("/repo-wt/feat"));
        assert!(v[1].is_detached);
        assert!(v[1].is_locked);
    }

    #[test]
    fn worktree_list_bare() {
        let out = "\
worktree /srv/foo.git
bare

";
        let v = worktree_list(out).unwrap();
        assert_eq!(v.len(), 1);
        assert!(v[0].is_bare);
        assert!(v[0].head.is_none());
        assert!(v[0].branch.is_none());
    }

    #[test]
    fn worktree_list_no_trailing_blank() {
        let out = "\
worktree /repo
HEAD abcdef0123456789abcdef0123456789abcdef01
branch refs/heads/main";
        let v = worktree_list(out).unwrap();
        assert_eq!(v.len(), 1);
    }

    // ── head info ────────────────────────────────────────────────────────

    #[test]
    fn head_info_full() {
        let line = "abcdef0123456789abcdef0123456789abcdef01\tAlice\t2024-08-15T12:34:56+00:00\tInitial commit\n";
        let h = head_info(line, Some("main".into())).unwrap();
        assert_eq!(h.sha.as_str(), "abcdef0123456789abcdef0123456789abcdef01");
        assert_eq!(h.author, "Alice");
        assert_eq!(h.summary, "Initial commit");
        assert_eq!(h.branch.as_deref(), Some("main"));
        assert_eq!(h.committer_when.year(), 2024);
    }

    #[test]
    fn head_info_subject_with_tabs() {
        // Subject may itself contain tabs — splitn(4) means we keep them.
        let line = "abcdef0123456789abcdef0123456789abcdef01\tBob\t2025-01-02T03:04:05Z\tfix:\tedge case\n";
        let h = head_info(line, None).unwrap();
        assert_eq!(h.summary, "fix:\tedge case");
        assert_eq!(h.branch, None);
    }

    #[test]
    fn head_info_bad_sha() {
        let line = "deadbeef\tAlice\t2024-01-01T00:00:00Z\tnope\n";
        assert!(matches!(head_info(line, None), Err(ParseError::BadSha { .. })));
    }

    #[test]
    fn head_info_bad_committer_date() {
        let line = "abcdef0123456789abcdef0123456789abcdef01\tAlice\tnotadate\tnope\n";
        assert!(matches!(head_info(line, None), Err(ParseError::BadField { field: "committer-date", .. })));
    }
}
