//! Pure ratatui rendering of `(AppCore, UiState, now)`.
//!
//! Per ARCHITECTURE.md non-negotiable #6, no I/O, no git, no fs. Everything
//! you see on screen is derived from `AppCore` (the projection) and
//! `UiState` (ephemeral UI bookkeeping).
//!
//! Layout (ASCII):
//!
//! ```text
//! ┌─Leaderboard──────────────┬─Diff────────┐
//! │ ▲ repo/wt   main  +12 -3 │ no diff yet │
//! │ ▼ repo/wt2  feat   +0 -0 │             │
//! │ ...                      │             │
//! ├─Ticker───────────────────┴─────────────┤
//! │ 12:34:01  alpha/main  HeadMoved        │
//! │ 12:34:00  alpha/feat  IndexChanged     │
//! ├────────────────────────────────────────┤
//! │ q quit  s sort:Heat  / filter  …       │
//! └────────────────────────────────────────┘
//! ```

use mogitor_domain::{Mono, WtId};
use mogitor_event::{Event, EventKind};
use mogitor_state::{AppCore, Worktree};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

use crate::app::{FocusedPane, Mode, SortMode, UiState};

/// Render a complete frame. Pure on (`AppCore`, `UiState`, `now`).
pub fn frame(f: &mut Frame<'_>, core: &AppCore, ui: &UiState, now: Mono) {
    let area = f.area();

    // Outer split: top body (leaderboard | diff), then ticker, then footer.
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(5),    // body
            Constraint::Length(5), // ticker
            Constraint::Length(2), // footer
        ])
        .split(area);

    // Body split: leaderboard (~⅔) | diff (~⅓).
    let body = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(66), Constraint::Percentage(34)])
        .split(outer[0]);

    let visible = ui.visible(core, now);
    leaderboard(f, body[0], core, ui, &visible, now);
    diff_pane(f, body[1], core, ui, &visible);
    ticker(f, outer[1], core);
    footer(f, outer[2], ui);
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
    let title = format!(
        "Leaderboard [{}] ({})",
        sort_label(ui.sort),
        visible.len()
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .border_style(border_style(ui.focus == FocusedPane::Leaderboard));

    let lines: Vec<Line> = visible
        .iter()
        .enumerate()
        .filter_map(|(i, id)| {
            let w = core.worktree(*id)?;
            Some(row_line(w, core, ui, i, now))
        })
        .collect();

    let para = Paragraph::new(lines).block(block);
    f.render_widget(para, area);
}

fn row_line<'a>(
    w: &'a Worktree,
    core: &'a AppCore,
    ui: &UiState,
    row_index: usize,
    now: Mono,
) -> Line<'a> {
    let trend = trend_glyph(w, now);
    let repo = core
        .repos()
        .find(|r| r.id == w.repo)
        .and_then(|r| r.common_dir.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("?");
    let wt_name = w
        .toplevel
        .as_deref()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("?");
    let branch = w.branch.as_deref().unwrap_or("-");
    let diff_str = format!(
        "+{} -{} F{}",
        w.diff_stat.insertions, w.diff_stat.deletions, w.diff_stat.files
    );
    let spark = sparkline(w);
    let badges = badges_str(w, ui);

    let pinned_marker = if ui.pinned.contains(&w.id) { "* " } else { "  " };
    let cursor_marker = if row_index == ui.cursor { "▶" } else { " " };

    let label = format!(
        "{cursor_marker}{pinned_marker}{trend} {repo}/{wt_name:<14} {branch:<14} {diff_str:<14} {spark}  {badges}"
    );

    let style = if row_index == ui.cursor {
        Style::default()
            .add_modifier(Modifier::REVERSED)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };

    Line::from(Span::styled(label, style))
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

fn badges_str(w: &Worktree, _ui: &UiState) -> String {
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
            let wt_name = w
                .toplevel
                .as_deref()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .unwrap_or("?");
            let head = w
                .head
                .as_ref()
                .map(|h| format!("{} {}", h.sha.short(), h.summary))
                .unwrap_or_else(|| "<no HEAD yet>".to_string());
            vec![
                Line::from(format!("selected: {wt_name}")),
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

// ── ticker ───────────────────────────────────────────────────────────────

pub(crate) fn ticker(f: &mut Frame<'_>, area: Rect, core: &AppCore) {
    let block = Block::default().borders(Borders::ALL).title("Ticker");
    let inner = block.inner(area);
    f.render_widget(block, area);

    let height = inner.height as usize;
    if height == 0 {
        return;
    }

    let lines: Vec<Line> = core
        .recent()
        .take(height)
        .map(|e| Line::from(format_recent(e, core)))
        .collect();

    let para = Paragraph::new(lines);
    f.render_widget(para, inner);
}

fn format_recent(e: &Event, core: &AppCore) -> String {
    // HH:MM:SS in UTC. We deliberately don't pull in a TZ DB — JSONL is UTC
    // by contract (non-negotiable #12) and the local-tz transform belongs in
    // bin/config, not here.
    let h = e.at.hour();
    let m = e.at.minute();
    let s = e.at.second();
    let kind = kind_label(&e.kind);

    let wt_name = core
        .worktree(e.wt)
        .and_then(|w| w.toplevel.as_deref())
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("?");
    let repo_name = core
        .worktree(e.wt)
        .and_then(|w| core.repos().find(|r| r.id == w.repo))
        .and_then(|r| r.common_dir.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("?");

    format!("{h:02}:{m:02}:{s:02}  {repo_name}/{wt_name}  {kind}")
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
                "{mode}  sort:{}  pins:{}{}",
                sort_label(ui.sort),
                ui.pinned.len(),
                filter_hint,
            )),
            Line::from(
                "q quit  j/k move  s sort  / filter  p pin  o lazygit  t tmux  e edit",
            ),
        ]
    };

    let para = Paragraph::new(lines);
    f.render_widget(para, area);
}

// ── helpers ──────────────────────────────────────────────────────────────

fn border_style(focused: bool) -> Style {
    if focused {
        Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    }
}
