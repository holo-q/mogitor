//! Pure ratatui rendering of `(AppCore, UiState, now)`.
//!
//! Per ARCHITECTURE.md non-negotiable #6, no I/O, no git, no fs. Everything
//! you see on screen is derived from `AppCore` (the projection) and
//! `UiState` (ephemeral UI bookkeeping).
//!
//! Layout (ASCII):
//!
//! ```text
//! ┌─Leaderboard──────────────┬─Diff────────┐  Diff hidden until `d`
//! │ ▲ repo/wt   main  +12 -3 │ no diff yet │
//! │ ▼ repo/wt2  feat   +0 -0 │             │
//! │ ...                      │             │
//! ├─Log──────────────────────┴─────────────┤  Log hidden until `l`
//! │ 12:34:01  alpha/main  HeadMoved        │
//! │ 12:34:00  alpha/feat  IndexChanged     │
//! ├────────────────────────────────────────┤
//! │ q quit  s sort:Heat  d diff  l log …   │
//! └────────────────────────────────────────┘
//! ```

use std::path::{Path, PathBuf};

use mogitor_domain::{Mono, WtId};
use mogitor_event::{Event, EventKind};
use mogitor_state::{AppCore, Worktree};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

use crate::app::{FocusedPane, Mode, SortMode, UiState};

/// Pulse half-life: a row's flash brightens to full on every event, then
/// linearly fades to background over this many seconds. Chosen so the eye
/// has time to track a row across a re-rank without burning into the
/// background long after activity stopped.
const FLASH_FADE_SECS: f32 = 2.5;

/// Width of the row's name column. Long worktree paths (e.g. nested
/// linked worktrees inside an `.archive/` tree) get ellipsis-prefixed
/// to fit; the tail is the most-distinguishing part.
const NAME_WIDTH: usize = 32;

/// Width of the branch column.
const BRANCH_WIDTH: usize = 16;

/// Width of the diff-stat column (`+I -D F`).
const DIFF_WIDTH: usize = 18;

/// Width reserved for the short activity sparkline.
const ACTIVITY_WIDTH: usize = 8;

/// Render a complete frame. Pure on (`AppCore`, `UiState`, `now`).
pub fn frame(f: &mut Frame<'_>, core: &AppCore, ui: &UiState, now: Mono) {
    let area = f.area();

    let visible = ui.visible(core, now);

    // Secondary panels are opt-in. The default monitor should be calm: a broad
    // spatial leaderboard first, with detail surfaces revealed only on demand.
    let outer_constraints = if ui.show_log {
        vec![
            Constraint::Min(5),    // body
            Constraint::Length(5), // log
            Constraint::Length(2), // footer
        ]
    } else {
        vec![
            Constraint::Min(5),    // body
            Constraint::Length(2), // footer
        ]
    };
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints(outer_constraints)
        .split(area);

    if ui.show_diff {
        // Body split: leaderboard (~⅔) | diff (~⅓).
        let body = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(66), Constraint::Percentage(34)])
            .split(outer[0]);
        leaderboard(f, body[0], core, ui, &visible, now);
        diff_pane(f, body[1], core, ui, &visible);
    } else {
        leaderboard(f, outer[0], core, ui, &visible, now);
    }

    let footer_area = if ui.show_log {
        log_pane(f, outer[1], core, ui);
        outer[2]
    } else {
        outer[1]
    };
    footer(f, footer_area, ui);
}

// ── leaderboard ──────────────────────────────────────────────────────────

pub(crate) fn leaderboard(
    f: &mut Frame<'_>,
    area: Rect,
    core: &AppCore,
    ui: &UiState,
    visible: &[WtId],
    now: Mono,
) {
    let title = format!("Leaderboard [{}] ({})", sort_label(ui.sort), visible.len());
    let block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .border_style(border_style(ui.focus == FocusedPane::Leaderboard));

    let mut lines = vec![leaderboard_header_line()];
    lines.extend(visible.iter().enumerate().filter_map(|(i, id)| {
        let w = core.worktree(*id)?;
        Some(row_line(w, core, ui, i, now))
    }));

    let para = Paragraph::new(lines).block(block);
    f.render_widget(para, area);
}

fn row_line<'a>(
    w: &'a Worktree,
    _core: &'a AppCore,
    ui: &UiState,
    row_index: usize,
    now: Mono,
) -> Line<'a> {
    let trend = trend_glyph(w, now);
    let name = display_name(w, &ui.roots, NAME_WIDTH);
    let branch = fit_width(w.branch.as_deref().unwrap_or("-"), BRANCH_WIDTH);
    let diff_str = fit_width(
        &format!(
            "+{} -{} F{}",
            w.diff_stat.insertions, w.diff_stat.deletions, w.diff_stat.files
        ),
        DIFF_WIDTH,
    );
    let spark = sparkline(w);
    let flags = flags_str(w, ui);

    let pinned_marker = if ui.pinned.contains(&w.id) {
        "* "
    } else {
        "  "
    };
    let cursor_marker = if row_index == ui.cursor { "▶" } else { " " };

    let label = format!(
        "{cursor_marker}{pinned_marker}{trend} {name} {branch} {diff_str} {spark:<ACTIVITY_WIDTH$} {flags}"
    );

    let mut style = pulse_style(w, now);
    if row_index == ui.cursor {
        style = style
            .add_modifier(Modifier::REVERSED)
            .add_modifier(Modifier::BOLD);
    }

    Line::from(Span::styled(label, style))
}

fn leaderboard_header_line() -> Line<'static> {
    Line::from(Span::styled(
        format!(
            "    {:<NAME_WIDTH$} {:<BRANCH_WIDTH$} {:<DIFF_WIDTH$} {:<ACTIVITY_WIDTH$} flags",
            "worktree", "branch", "diff", "activity",
        ),
        Style::default()
            .fg(Color::Gray)
            .add_modifier(Modifier::BOLD),
    ))
}

/// Build the row's display name: path **relative to** the longest matching
/// scan root, ellipsis-truncated to `width` chars from the leading edge so
/// the visually distinguishing tail stays readable.
///
/// Examples (with `roots = [~/holoq]`):
///   `~/holoq/repo-kit/foo`              → `repo-kit/foo`
///   `~/holoq/repo-tool/mogitor`         → `repo-tool/mogitor`
///   `~/elsewhere/proj`                  → `~/elsewhere/proj` (no root match → absolute)
///   `~/holoq` itself                    → `holoq` (basename fallback)
fn display_name(w: &Worktree, roots: &[PathBuf], width: usize) -> String {
    let path: &Path = w.toplevel.as_deref().unwrap_or(w.gitdir.as_path());

    let stripped: &Path = roots
        .iter()
        .filter(|r| path.starts_with(r))
        .max_by_key(|r| r.as_os_str().len())
        .and_then(|r| path.strip_prefix(r).ok())
        .unwrap_or(path);

    let s = if stripped.as_os_str().is_empty() {
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("?")
            .to_string()
    } else {
        stripped.display().to_string()
    };

    fit_width(&s, width)
}

/// Pad-or-truncate a string to exactly `width` chars. Truncation keeps the
/// tail (last `width - 1` chars) prefixed with `…` because the most-
/// distinguishing part of a path is at the end.
fn fit_width(s: &str, width: usize) -> String {
    let count = s.chars().count();
    if count <= width {
        format!("{s:<width$}")
    } else if width <= 1 {
        "…".chars().take(width).collect()
    } else {
        let skip = count - (width - 1);
        let tail: String = s.chars().skip(skip).collect();
        format!("…{tail}")
    }
}

/// Linear flash intensity in [0, 1]: 1 right after `last_event_at`, fading to
/// 0 over `FLASH_FADE_SECS`. This is the load-bearing time-to-color signal.
fn flash_intensity(w: &Worktree, now: Mono) -> f32 {
    let dt = now.saturating_duration_since(w.last_event_at).as_secs_f32();
    (1.0 - dt / FLASH_FADE_SECS).clamp(0.0, 1.0)
}

/// Map flash intensity to a foreground color. Discrete bands instead of true
/// 24-bit interpolation so we render reasonably on terminals without truecolor.
/// Idle rows are dim grey so a fresh event genuinely pops.
fn pulse_style(w: &Worktree, now: Mono) -> Style {
    let i = flash_intensity(w, now);
    if i > 0.75 {
        Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD)
    } else if i > 0.45 {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    } else if i > 0.20 {
        Style::default().fg(Color::Yellow)
    } else if i > 0.0 {
        Style::default().fg(Color::Gray)
    } else {
        // Cold: tone down so flashing rows visibly dominate the eye.
        Style::default().fg(Color::DarkGray)
    }
}

/// ▲ rising heat, ▼ cooling, - flat. Decided by comparing instantaneous heat
/// to its EMA-equivalent over the spark window — but we don't have an EMA, so
/// we approximate with: any spark activity in the last few seconds → ▲;
/// otherwise heat decaying toward 0 → ▼; truly idle → -.
///
/// `Spark::iter` is a forward-only iterator (oldest → newest). We materialize
/// to a `Vec` so we can address the tail.
fn trend_glyph(w: &Worktree, now: Mono) -> char {
    let heat = w.heat.now(now);
    let buckets: Vec<u32> = w.spark.iter().collect();
    let tail = buckets.len().saturating_sub(5);
    let recent: u32 = buckets[tail..].iter().sum();
    if recent > 0 {
        '▲'
    } else if heat > 0.5 {
        '▼'
    } else {
        '-'
    }
}

/// 4-glyph autoscaled sparkline from the last 4 buckets.
fn sparkline(w: &Worktree) -> String {
    let glyphs = ['▁', '▃', '▆', '▮'];
    let buckets: Vec<u32> = w.spark.iter().collect();
    let tail = buckets.len().saturating_sub(4);
    let recent: &[u32] = &buckets[tail..];
    let peak = recent.iter().copied().max().unwrap_or(0);
    if peak == 0 {
        return "    ".to_string();
    }
    recent
        .iter()
        .map(|&v| {
            let idx = ((v as f64 / peak as f64) * (glyphs.len() as f64 - 1.0)).round() as usize;
            glyphs[idx.min(glyphs.len() - 1)]
        })
        .collect()
}

/// Compact row flags:
/// - L lock held
/// - C conflict detected
/// - ^N commits ahead of upstream
/// - A attached agent/process
/// - ! degraded watcher
fn flags_str(w: &Worktree, _ui: &UiState) -> String {
    let mut s = String::new();
    if !w.locks.is_empty() {
        s.push('L');
    }
    if !w.conflict.is_empty() {
        s.push('C');
    }
    if w.upstream.ahead > 0 {
        s.push_str(&format!("^{}", w.upstream.ahead));
    }
    if !w.procs.is_empty() {
        s.push('A');
    }
    if w.watch_degraded.is_some() {
        s.push('!');
    }
    s
}

fn sort_label(sort: SortMode) -> &'static str {
    match sort {
        SortMode::Heat => "Heat",
        SortMode::Recency => "Recency",
        SortMode::Churn => "Churn",
        SortMode::Unpushed => "Unpushed",
        SortMode::Agent => "Agent",
        SortMode::Branch => "Branch",
    }
}

// ── diff pane (placeholder) ──────────────────────────────────────────────

pub(crate) fn diff_pane(
    f: &mut Frame<'_>,
    area: Rect,
    core: &AppCore,
    ui: &UiState,
    visible: &[WtId],
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title("Diff")
        .border_style(border_style(ui.focus == FocusedPane::Diff));

    // Per the build sheet, the real diff renderer lands later. For now we
    // surface enough context to confirm wiring without touching git or fs.
    let body: Vec<Line> = match visible.get(ui.cursor).and_then(|id| core.worktree(*id)) {
        Some(w) => {
            let name = display_name(w, &ui.roots, 64);
            let head = w
                .head
                .as_ref()
                .map(|h| format!("{} {}", h.sha.short(), h.summary))
                .unwrap_or_else(|| "<no HEAD yet>".to_string());
            vec![
                Line::from(format!("selected: {}", name.trim_end())),
                Line::from(format!("branch:   {}", w.branch.as_deref().unwrap_or("-"))),
                Line::from(format!("head:     {head}")),
                Line::from(""),
                Line::from("(no diff renderer yet — selected: see above)"),
            ]
        }
        None => vec![Line::from("no selection")],
    };

    let para = Paragraph::new(body).block(block);
    f.render_widget(para, area);
}

// ── log ──────────────────────────────────────────────────────────────────

pub(crate) fn log_pane(f: &mut Frame<'_>, area: Rect, core: &AppCore, ui: &UiState) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title("Log")
        .border_style(border_style(ui.focus == FocusedPane::Log));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let height = inner.height as usize;
    if height == 0 {
        return;
    }

    let lines: Vec<Line> = core
        .recent()
        .take(height)
        .map(|e| Line::from(format_recent(e, core, &ui.roots)))
        .collect();

    let para = Paragraph::new(lines);
    f.render_widget(para, inner);
}

fn format_recent(e: &Event, core: &AppCore, roots: &[PathBuf]) -> String {
    // HH:MM:SS in UTC. We deliberately don't pull in a TZ DB — JSONL is UTC
    // by contract (non-negotiable #12) and the local-tz transform belongs in
    // bin/config, not here.
    let h = e.at.hour();
    let m = e.at.minute();
    let s = e.at.second();
    let kind = kind_label(&e.kind);

    let name = core
        .worktree(e.wt)
        .map(|w| display_name(w, roots, NAME_WIDTH))
        .unwrap_or_else(|| "?".to_string());

    format!("{h:02}:{m:02}:{s:02}  {name}  {kind}")
}

fn kind_label(k: &EventKind) -> &'static str {
    match k {
        EventKind::WorktreeDiscovered { .. } => "WorktreeDiscovered",
        EventKind::WorktreeForgotten => "WorktreeForgotten",
        EventKind::HeadMoved { .. } => "HeadMoved",
        EventKind::IndexChanged => "IndexChanged",
        EventKind::DiffStatChanged { .. } => "DiffStatChanged",
        EventKind::UpstreamCounted { .. } => "UpstreamCounted",
        EventKind::LockChanged { .. } => "LockChanged",
        EventKind::ConflictChanged { .. } => "ConflictChanged",
        EventKind::RebaseChanged { .. } => "RebaseChanged",
        EventKind::WorkTreeTouched { .. } => "WorkTreeTouched",
        EventKind::WatchDegraded { .. } => "WatchDegraded",
        EventKind::ProcessAttached { .. } => "ProcessAttached",
        EventKind::ProcessDetached { .. } => "ProcessDetached",
        EventKind::ProcessUpdated { .. } => "ProcessUpdated",
        EventKind::Tick => "Tick",
    }
}

// ── footer ───────────────────────────────────────────────────────────────

pub(crate) fn footer(f: &mut Frame<'_>, area: Rect, ui: &UiState) {
    let lines = if ui.editing_filter {
        vec![
            Line::from(vec![
                Span::styled("filter: ", Style::default().add_modifier(Modifier::BOLD)),
                Span::raw(&ui.filter_buf),
                Span::styled("_", Style::default().add_modifier(Modifier::SLOW_BLINK)),
            ]),
            Line::from("Enter commit  Esc cancel"),
        ]
    } else {
        let mode = match ui.mode {
            Mode::Live => "Live",
            Mode::Replay => "Replay",
        };
        let filter_hint = match &ui.filter {
            Some(s) => format!(" filter:{s}"),
            None => String::new(),
        };
        vec![
            Line::from(format!(
                "{mode}  sort:{}  pins:{}  diff:{}  log:{}{}  flags:L lock C conflict ^ahead A agent !watch",
                sort_label(ui.sort),
                ui.pinned.len(),
                panel_state(ui.show_diff),
                panel_state(ui.show_log),
                filter_hint,
            )),
            Line::from(
                "q quit  j/k move  s sort  / filter  d diff  l log  p pin  o lazygit  t tmux  e edit",
            ),
        ]
    };

    let para = Paragraph::new(lines);
    f.render_widget(para, area);
}

// ── helpers ──────────────────────────────────────────────────────────────

fn border_style(focused: bool) -> Style {
    if focused {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    }
}

fn panel_state(show: bool) -> &'static str {
    if show { "on" } else { "off" }
}
