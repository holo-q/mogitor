//! `UiState` — ephemeral, locally-owned UI state.
//!
//! The reducer (`UiState::update`) is **pure**: given an `Action` and a
//! borrowed `&AppCore` it folds the intent into self and optionally produces
//! a `Command` for the composition root to execute.
//!
//! Per ARCHITECTURE.md §2 and non-negotiable #6/#8:
//! - this module performs no I/O,
//! - it never produces an `Event`,
//! - `Action`/`Command` never cross a serialization boundary.
//!
//! # Sort & filter (the leaderboard policy)
//!
//! The visible-row computation in [`UiState::visible`] is the single source of
//! truth for ordering. Renderers (`view::frame`) consume it untouched. Sort
//! semantics:
//!
//! | mode      | key                                                   | tiebreak           |
//! |-----------|-------------------------------------------------------|--------------------|
//! | Heat      | `heat.now(now)` desc                                  | last_event_at desc |
//! | Recency   | `last_event_at` desc                                  | id asc             |
//! | Churn     | `diff_stat.churn()` desc                              | last_event_at desc |
//! | Unpushed  | `upstream.ahead` desc                                 | last_event_at desc |
//! | Agent     | has-attached-process desc                             | heat desc          |
//! | Branch    | `branch` lex asc (None last)                          | id asc             |
//!
//! Pinned worktrees float to the top of the visible list regardless of sort.
//! Filter (case-insensitive substring) matches on `repo/wt-basename` and
//! `branch`.

use std::path::Path;

use mogitor_domain::{Mono, WtId};
use mogitor_state::AppCore;
use smallvec::SmallVec;
use time::OffsetDateTime;

use crate::action::Action;
use crate::command::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Live event stream from watchers.
    Live,
    /// Replaying from a JSONL log.
    Replay,
}

/// Order in which [`Action::CycleSort`] walks; also the canonical declaration
/// order for any UI that lays out sort hotkeys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortMode {
    Heat,
    Recency,
    Churn,
    Unpushed,
    Agent,
    Branch,
}

impl SortMode {
    /// All variants in declaration order. Hand-maintained because Rust does
    /// not yet expose enum reflection — keep aligned with the variants above.
    pub const ALL: [SortMode; 6] = [
        SortMode::Heat,
        SortMode::Recency,
        SortMode::Churn,
        SortMode::Unpushed,
        SortMode::Agent,
        SortMode::Branch,
    ];

    /// Next variant, wrapping at the end.
    pub fn next(self) -> SortMode {
        let i = Self::ALL.iter().position(|m| *m == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusedPane {
    Leaderboard,
    Diff,
    Log,
}

/// Pure UI state. No background tasks, no subscriptions, no I/O.
#[derive(Clone, Debug)]
pub struct UiState {
    pub mode: Mode,
    pub sort: SortMode,
    pub focus: FocusedPane,
    /// Secondary panels start hidden so unrelated activity does not constantly
    /// pull the eye away from the spatial leaderboard. Hotkeys can reveal them
    /// when the user wants detail.
    pub show_diff: bool,
    pub show_log: bool,
    /// Index into the currently-sorted, filtered, pinned-on-top leaderboard.
    pub cursor: usize,
    /// Active filter (substring, case-insensitive). `None` means "no filter".
    pub filter: Option<String>,
    /// In-progress filter text while [`editing_filter`] is true.
    pub filter_buf: String,
    pub editing_filter: bool,
    /// Worktrees that float to the top of the visible list. Small inline cap
    /// because most users will pin 0–3 things at once; spilling to the heap
    /// is fine but rare.
    pub pinned: SmallVec<[WtId; 4]>,
    /// Last replay-seek target, for display in the footer.
    pub replay_at: Option<OffsetDateTime>,
    /// Scan roots, set once at startup. Used by the renderer to display
    /// each worktree's path *relative to* the longest matching root —
    /// so `~/holoq/repo-kit/foo` renders as `repo-kit/foo` when the user
    /// passed `--root ~/holoq`. Not part of the reducer's mutation surface.
    pub roots: Vec<std::path::PathBuf>,
}

impl UiState {
    pub fn new() -> Self {
        Self {
            mode: Mode::Live,
            sort: SortMode::Heat,
            focus: FocusedPane::Leaderboard,
            show_diff: false,
            show_log: false,
            cursor: 0,
            filter: None,
            filter_buf: String::new(),
            editing_filter: false,
            pinned: SmallVec::new(),
            replay_at: None,
            roots: Vec::new(),
        }
    }

    /// Fold an [`Action`] and optionally emit a [`Command`] for the bin to
    /// execute. Pure: no I/O, no time reads beyond what the `AppCore` already
    /// exposes through its worktrees' fields.
    ///
    /// Returns `Some(Command)` iff the action requests a side effect.
    pub fn update(&mut self, action: Action, core: &AppCore) -> Option<Command> {
        match action {
            // ── lifecycle ────────────────────────────────────────────────
            Action::Quit => Some(Command::Quit),

            // ── cursor / scroll ──────────────────────────────────────────
            // Cursor moves are clamped to the visible-row count using a
            // *lightweight* count derived from `core` — no full sort needed
            // here. We approximate with `worktrees().count()` because pins
            // don't change the count, only the order. Filter narrows the
            // count, so when a filter is active we consult `count_visible`
            // for an exact bound.
            Action::Up => {
                self.cursor = self.cursor.saturating_sub(1);
                None
            }
            Action::Down => {
                let max = self.count_visible(core).saturating_sub(1);
                if self.cursor < max {
                    self.cursor += 1;
                }
                None
            }
            Action::PageUp => {
                self.cursor = self.cursor.saturating_sub(PAGE);
                None
            }
            Action::PageDown => {
                let max = self.count_visible(core).saturating_sub(1);
                self.cursor = (self.cursor + PAGE).min(max);
                None
            }
            Action::Home => {
                self.cursor = 0;
                None
            }
            Action::End => {
                self.cursor = self.count_visible(core).saturating_sub(1);
                None
            }

            // ── sort ─────────────────────────────────────────────────────
            Action::CycleSort => {
                self.sort = self.sort.next();
                self.cursor = 0;
                None
            }
            Action::SetSort(m) => {
                self.sort = m;
                self.cursor = 0;
                None
            }

            // ── filter ───────────────────────────────────────────────────
            Action::BeginFilter => {
                self.editing_filter = true;
                self.filter_buf.clear();
                None
            }
            Action::UpdateFilter(s) => {
                self.filter_buf = s;
                None
            }
            Action::CommitFilter => {
                self.editing_filter = false;
                let trimmed = self.filter_buf.trim();
                self.filter = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                };
                self.filter_buf.clear();
                self.cursor = 0;
                None
            }
            Action::CancelFilter => {
                self.editing_filter = false;
                self.filter_buf.clear();
                None
            }

            // ── pinning ──────────────────────────────────────────────────
            Action::PinSelected => {
                if let Some(wt) = self.selected_id(core)
                    && !self.pinned.contains(&wt)
                {
                    self.pinned.push(wt);
                }
                None
            }
            Action::UnpinSelected => {
                if let Some(wt) = self.selected_id(core)
                    && let Some(idx) = self.pinned.iter().position(|p| *p == wt)
                {
                    self.pinned.remove(idx);
                }
                None
            }

            // ── pane / mode ──────────────────────────────────────────────
            Action::FocusPane(p) => {
                match p {
                    FocusedPane::Leaderboard => {}
                    FocusedPane::Diff => self.show_diff = true,
                    FocusedPane::Log => self.show_log = true,
                }
                self.focus = p;
                None
            }
            Action::ToggleDiff => {
                self.show_diff = !self.show_diff;
                self.focus = if self.show_diff {
                    FocusedPane::Diff
                } else if self.focus == FocusedPane::Diff {
                    FocusedPane::Leaderboard
                } else {
                    self.focus
                };
                None
            }
            Action::ToggleLog => {
                self.show_log = !self.show_log;
                self.focus = if self.show_log {
                    FocusedPane::Log
                } else if self.focus == FocusedPane::Log {
                    FocusedPane::Leaderboard
                } else {
                    self.focus
                };
                None
            }
            Action::SetMode(m) => {
                self.mode = m;
                None
            }

            // ── replay ───────────────────────────────────────────────────
            Action::SeekReplay(at) => {
                self.replay_at = Some(at);
                // Note: bin still has to actually re-source events from the
                // replayer for that timestamp. The `Command` enum does not
                // currently carry a SeekReplay; the bin reads `replay_at`
                // directly (or a future Command::SeekReplay can be added).
                None
            }

            // ── side-effect intents ──────────────────────────────────────
            Action::OpenSelectedInLazygit => self.selected_id(core).and_then(|wt| {
                let toplevel = core.worktree(wt)?.toplevel.clone()?;
                Some(Command::OpenLazygit { wt, toplevel })
            }),
            Action::JumpToSelectedTmuxPane => {
                self.selected_id(core).map(|wt| Command::JumpTmux { wt })
            }
            Action::OpenSelectedInEditor => self.selected_id(core).and_then(|wt| {
                let path = core.worktree(wt)?.toplevel.clone()?;
                Some(Command::OpenEditor { path })
            }),

            // ── tick (no-op for state; a redraw cue) ─────────────────────
            Action::Tick => None,
        }
    }

    /// Currently-visible, sorted, filtered, pin-prioritized list of worktree
    /// ids. Pure: relies only on `core` and `now` for the heat decay term.
    pub fn visible(&self, core: &AppCore, now: Mono) -> Vec<WtId> {
        let filter = self.filter.as_deref().map(|s| s.to_lowercase());

        let mut rows: Vec<WtId> = core
            .worktrees()
            .filter(|w| {
                let Some(ref needle) = filter else {
                    return true;
                };
                row_matches_filter(w, needle, core)
            })
            .map(|w| w.id)
            .collect();

        // Apply sort first, then float pins to the top.
        sort_in_place(&mut rows, core, self.sort, now);

        if !self.pinned.is_empty() {
            // Stable partition: pinned (in `pinned` order) come first, then
            // the rest in the sorted order.
            let mut pinned_present: Vec<WtId> = self
                .pinned
                .iter()
                .copied()
                .filter(|p| rows.contains(p))
                .collect();
            let rest: Vec<WtId> = rows
                .into_iter()
                .filter(|id| !pinned_present.contains(id))
                .collect();
            pinned_present.extend(rest);
            rows = pinned_present;
        }

        rows
    }

    /// Visible row count, useful for cursor clamping. We compute it the same
    /// way as `visible` minus the heavy sort, since clamping doesn't care
    /// about order — only the row count.
    pub(crate) fn count_visible(&self, core: &AppCore) -> usize {
        match self.filter.as_deref() {
            None => core.worktrees().count(),
            Some(needle) => {
                let needle = needle.to_lowercase();
                core.worktrees()
                    .filter(|w| row_matches_filter(w, &needle, core))
                    .count()
            }
        }
    }

    /// Resolve the currently-selected worktree id by re-running the visible
    /// query at `Mono::now()` — this is the only place we read a clock, and
    /// only because the caller didn't pass one.
    ///
    /// For purity-sensitive callers, prefer `selected_id_at(core, now)`.
    fn selected_id(&self, core: &AppCore) -> Option<WtId> {
        self.selected_id_at(core, mogitor_domain::now_mono())
    }

    /// Like [`selected_id`], but with an explicit `now` for the heat decay
    /// term. Lets tests be deterministic.
    pub fn selected_id_at(&self, core: &AppCore, now: Mono) -> Option<WtId> {
        let rows = self.visible(core, now);
        rows.get(self.cursor).copied()
    }
}

impl Default for UiState {
    fn default() -> Self {
        Self::new()
    }
}

/// PageUp/PageDown step. Conservative default; the real terminal will scroll
/// to whatever fits the rendered list anyway.
const PAGE: usize = 10;

/// Case-insensitive substring match against `repo_basename/wt_basename` and
/// `branch`. Pure on the worktree fields.
fn row_matches_filter(w: &mogitor_state::Worktree, needle: &str, core: &AppCore) -> bool {
    let wt_basename = w
        .toplevel
        .as_deref()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let repo_basename = core
        .repos()
        .find(|r| r.id == w.repo)
        .and_then(|r| basename_of(&r.common_dir))
        .unwrap_or("");
    let branch = w.branch.as_deref().unwrap_or("");
    let composite = format!("{repo_basename}/{wt_basename}");

    composite.to_lowercase().contains(needle) || branch.to_lowercase().contains(needle)
}

/// Best-effort basename extraction. Returns "" rather than allocating on the
/// failure path because callers concatenate the result.
fn basename_of(p: &Path) -> Option<&str> {
    p.file_name().and_then(|n| n.to_str())
}

/// Sort `ids` according to `mode`. Pulls the `Worktree` out of `core` per id;
/// missing ids are sorted to the end (this should not happen, since `ids`
/// comes from `core.worktrees()` in the first place).
fn sort_in_place(ids: &mut [WtId], core: &AppCore, mode: SortMode, now: Mono) {
    use std::cmp::Ordering;

    ids.sort_by(|a, b| {
        let wa = core.worktree(*a);
        let wb = core.worktree(*b);
        match (wa, wb) {
            (Some(wa), Some(wb)) => match mode {
                SortMode::Heat => f64_desc(wa.heat.now(now), wb.heat.now(now))
                    .then_with(|| wb.last_event_at.cmp(&wa.last_event_at)),
                SortMode::Recency => wb
                    .last_event_at
                    .cmp(&wa.last_event_at)
                    .then_with(|| wa.id.cmp(&wb.id)),
                SortMode::Churn => wb
                    .diff_stat
                    .churn()
                    .cmp(&wa.diff_stat.churn())
                    .then_with(|| wb.last_event_at.cmp(&wa.last_event_at)),
                SortMode::Unpushed => wb
                    .upstream
                    .ahead
                    .cmp(&wa.upstream.ahead)
                    .then_with(|| wb.last_event_at.cmp(&wa.last_event_at)),
                SortMode::Agent => {
                    let aa = !wa.procs.is_empty();
                    let ab = !wb.procs.is_empty();
                    // true (has agent) sorts first.
                    ab.cmp(&aa)
                        .then_with(|| f64_desc(wa.heat.now(now), wb.heat.now(now)))
                }
                SortMode::Branch => match (&wa.branch, &wb.branch) {
                    (Some(x), Some(y)) => x.to_lowercase().cmp(&y.to_lowercase()),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => wa.id.cmp(&wb.id),
                },
            },
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }
    });
}

/// Descending-by-f64 ordering. NaN sorts last.
fn f64_desc(a: f64, b: f64) -> std::cmp::Ordering {
    b.partial_cmp(&a).unwrap_or(std::cmp::Ordering::Equal)
}
