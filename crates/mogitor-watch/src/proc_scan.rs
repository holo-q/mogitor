//! Periodic `/proc/*/cwd` scanner — best-effort process attribution.
//!
//! ARCHITECTURE.md non-negotiable #11: process attribution is best-effort,
//! never load-bearing. Treat every read failure as "process disappeared
//! between epochs" and move on.
//!
//! Output:
//! - `ProcessAttached` when a pid first appears with cwd inside a tracked wt.
//! - `ProcessUpdated` when its agent hint changes (re-probe).
//! - `ProcessDetached` when it disappears, or its cwd moves out.
//!
//! Agent-hint heuristics live in [`infer_agent`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use mogitor_domain::{AgentHint, EditorKind, ProcAttach, WtId, now_wall};
use mogitor_event::{Event, EventKind};
use tokio::sync::{broadcast, Mutex};
use tokio_util::sync::CancellationToken;
use tracing::debug;

/// Shared state seen by the proc-scan + the supervisor (which pushes
/// new worktrees in here as Discovery resolves them).
#[derive(Default)]
pub struct WorktreeIndex {
    pub by_top: HashMap<PathBuf, WtId>, // canonical toplevel → wt id
}

impl WorktreeIndex {
    pub fn insert(&mut self, top: PathBuf, wt: WtId) {
        self.by_top.insert(top, wt);
    }

    /// Find the wt whose toplevel is the *longest* prefix of `cwd`. That
    /// matters when worktrees are nested (linked worktrees can be siblings
    /// of the toplevel, but a user can also create them anywhere). Return
    /// `None` if no tracked worktree contains `cwd`.
    pub fn match_cwd(&self, cwd: &Path) -> Option<WtId> {
        let mut best: Option<(usize, WtId)> = None;
        for (top, wt) in &self.by_top {
            if cwd.starts_with(top) {
                let len = top.as_os_str().len();
                match best {
                    Some((b, _)) if b >= len => {}
                    _ => best = Some((len, *wt)),
                }
            }
        }
        best.map(|(_, wt)| wt)
    }
}

/// Spawn the `/proc` scanner. The scanner is purely additive — it never
/// blocks the rest of the system, and shut-down is immediate via `cancel`.
pub fn spawn(
    index: Arc<Mutex<WorktreeIndex>>,
    tx: broadcast::Sender<Event>,
    interval: Duration,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        run(index, tx, interval, cancel).await;
    })
}

async fn run(
    index: Arc<Mutex<WorktreeIndex>>,
    tx: broadcast::Sender<Event>,
    interval: Duration,
    cancel: CancellationToken,
) {
    let mut last: HashMap<u32, Tracked> = HashMap::new();
    let mut iv = tokio::time::interval(interval);
    iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = iv.tick() => {
                let snapshot = scan_once(&index).await;
                emit_diff(&mut last, snapshot, &tx);
            }
        }
    }
}

/// One epoch's snapshot: { pid → (wt, attach) }.
type Snapshot = HashMap<u32, (WtId, ProcAttach)>;

async fn scan_once(index: &Arc<Mutex<WorktreeIndex>>) -> Snapshot {
    let mut out = Snapshot::new();
    let proc = Path::new("/proc");
    // /proc may not exist on non-Linux test hosts; that's fine.
    let Ok(mut rd) = tokio::fs::read_dir(proc).await else {
        return out;
    };
    let idx = index.lock().await;
    while let Ok(Some(entry)) = rd.next_entry().await {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        let Ok(pid) = s.parse::<u32>() else { continue };

        let cwd_link = entry.path().join("cwd");
        let Ok(cwd) = tokio::fs::read_link(&cwd_link).await else { continue };
        // Canonicalise; the symlink target may be relative on weird kernels.
        let cwd_canon = std::fs::canonicalize(&cwd).unwrap_or(cwd);
        let Some(wt) = idx.match_cwd(&cwd_canon) else { continue };

        // Read the cmdline (NUL-delimited). If we can't, we still emit a
        // best-effort attach with empty cmdline.
        let cmdline = tokio::fs::read(entry.path().join("cmdline"))
            .await
            .ok()
            .map(|b| {
                let s = String::from_utf8_lossy(&b).into_owned();
                s.replace('\0', " ").trim().to_owned()
            })
            .unwrap_or_default();

        // Env probe: best-effort. Many processes mark `/proc/<pid>/environ`
        // as `0400` for non-root readers; failure is the common case.
        let env = tokio::fs::read(entry.path().join("environ"))
            .await
            .ok()
            .unwrap_or_default();

        let agent = infer_agent(&cmdline, &env);
        out.insert(pid, (wt, ProcAttach { pid, cmdline, agent }));
    }
    out
}

fn emit_diff(
    last: &mut HashMap<u32, Tracked>,
    now: Snapshot,
    tx: &broadcast::Sender<Event>,
) {
    // Detach: in `last`, missing from `now`.
    let now_pids: std::collections::HashSet<u32> = now.keys().copied().collect();
    let dead: Vec<u32> = last
        .keys()
        .filter(|p| !now_pids.contains(p))
        .copied()
        .collect();
    for pid in dead {
        if let Some(t) = last.remove(&pid) {
            let _ = tx.send(Event::new(
                now_wall(),
                t.wt,
                EventKind::ProcessDetached { pid },
            ));
        }
    }

    // Attach / Update: walk `now`.
    for (pid, (wt, attach)) in now {
        match last.get(&pid) {
            None => {
                // New attachment.
                let _ = tx.send(Event::new(
                    now_wall(),
                    wt,
                    EventKind::ProcessAttached { attach: attach.clone() },
                ));
                last.insert(pid, Tracked { wt, hint: attach.agent });
            }
            Some(prev) if prev.wt != wt => {
                // Process moved cwd: emit detach then attach.
                let _ = tx.send(Event::new(
                    now_wall(),
                    prev.wt,
                    EventKind::ProcessDetached { pid },
                ));
                let _ = tx.send(Event::new(
                    now_wall(),
                    wt,
                    EventKind::ProcessAttached { attach: attach.clone() },
                ));
                last.insert(pid, Tracked { wt, hint: attach.agent });
            }
            Some(prev) if prev.hint != attach.agent => {
                // Agent hint refined.
                let _ = tx.send(Event::new(
                    now_wall(),
                    wt,
                    EventKind::ProcessUpdated { attach: attach.clone() },
                ));
                last.insert(pid, Tracked { wt, hint: attach.agent });
            }
            _ => {} // Unchanged; no event.
        }
    }
}

#[derive(Clone)]
struct Tracked {
    wt: WtId,
    hint: AgentHint,
}

/// Heuristic mapping from cmdline + env-bytes to an agent hint.
///
/// `env` is the raw `/proc/<pid>/environ` payload (NUL-delimited K=V pairs).
/// We do not parse it as UTF-8 wholesale; we look for the prefixes we care
/// about (`CLAUDE_SESSION_ID=`, `CODEX_RUN_ID=`).
pub fn infer_agent(cmdline: &str, env: &[u8]) -> AgentHint {
    // Take the basename of the first token to avoid matching paths that
    // happen to *contain* "vim" but aren't actually vim.
    let exe = cmdline
        .split_whitespace()
        .next()
        .map(|t| Path::new(t).file_name().and_then(|n| n.to_str()).unwrap_or(t))
        .unwrap_or("");

    match exe {
        "claude" | "claude-code" => {
            AgentHint::Claude {
                session: env_var(env, b"CLAUDE_SESSION_ID="),
            }
        }
        "codex" | "codex-cli" => {
            AgentHint::Codex {
                run: env_var(env, b"CODEX_RUN_ID="),
            }
        }
        "aider" => AgentHint::Aider,
        "nvim" => AgentHint::Human { editor: EditorKind::Neovim },
        "vim" => AgentHint::Human { editor: EditorKind::Vim },
        "emacs" => AgentHint::Human { editor: EditorKind::Emacs },
        "code" | "code-insiders" => AgentHint::Human { editor: EditorKind::VsCode },
        "hx" | "helix" => AgentHint::Human { editor: EditorKind::Helix },
        "zed" => AgentHint::Human { editor: EditorKind::Zed },
        _ => {
            debug!(target: "mogitor::watch::proc_scan", exe, "unknown agent exe");
            AgentHint::Unknown
        }
    }
}

fn env_var(env: &[u8], prefix: &[u8]) -> Option<String> {
    for piece in env.split(|&b| b == 0) {
        if piece.starts_with(prefix) {
            let v = &piece[prefix.len()..];
            if v.is_empty() {
                return None;
            }
            return Some(String::from_utf8_lossy(v).into_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_hint_classifies_known_exes() {
        assert!(matches!(
            infer_agent("/usr/bin/nvim file.rs", &[]),
            AgentHint::Human { editor: EditorKind::Neovim }
        ));
        assert!(matches!(
            infer_agent("aider --model x", &[]),
            AgentHint::Aider
        ));
        assert!(matches!(infer_agent("ls", &[]), AgentHint::Unknown));
    }

    #[test]
    fn claude_session_pulled_from_env() {
        let env = b"FOO=bar\0CLAUDE_SESSION_ID=abc123\0BAZ=qux\0";
        match infer_agent("claude", env) {
            AgentHint::Claude { session: Some(s) } => assert_eq!(s, "abc123"),
            other => panic!("expected Claude/abc123, got {other:?}"),
        }
    }

    #[test]
    fn match_cwd_picks_longest_prefix() {
        let mut idx = WorktreeIndex::default();
        let outer = WtId::from_path(Path::new("/a"));
        let inner = WtId::from_path(Path::new("/a/b"));
        idx.insert(PathBuf::from("/a"), outer);
        idx.insert(PathBuf::from("/a/b"), inner);
        assert_eq!(idx.match_cwd(Path::new("/a/b/c")), Some(inner));
        assert_eq!(idx.match_cwd(Path::new("/a/x")), Some(outer));
        assert_eq!(idx.match_cwd(Path::new("/z")), None);
    }
}
