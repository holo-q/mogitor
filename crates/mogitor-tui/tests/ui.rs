//! End-to-end behavioural tests for `mogitor-tui`.
//!
//! Per ARCHITECTURE.md §10, this layer is exercised through the public API
//! only: build a fixture `AppCore` by applying real `Event`s, drive
//! `UiState::update`, and assert on the resulting state, returned `Command`s,
//! or rendered `Buffer` contents.
//!
//! No I/O, no git, no fs — same purity envelope as the crate itself.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crossterm::event::{Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use mogitor_domain::{DiffStat, RepoId, Sha, Upstream, Wall, WtId, now_mono, now_wall};
use mogitor_event::{Event, EventKind};
use mogitor_state::AppCore;
use mogitor_tui::app::{Mode, SortMode, UiState};
use mogitor_tui::{Action, Command};
// Re-exports we exercise to lock down the public API surface — if any of
// these get dropped from `lib.rs`, this file fails to compile.
#[allow(unused_imports)]
use mogitor_tui::{FocusedPane, Mode as _Mode, SortMode as _SortMode, UiState as _UiState};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

// ── fixture helpers ──────────────────────────────────────────────────────

fn wt_alpha() -> WtId {
    WtId::from_path(Path::new("/repos/alpha/main"))
}
fn wt_beta() -> WtId {
    WtId::from_path(Path::new("/repos/beta/feat"))
}
fn repo_alpha() -> RepoId {
    RepoId::from_path(Path::new("/repos/alpha/.git"))
}
fn repo_beta() -> RepoId {
    RepoId::from_path(Path::new("/repos/beta/.git"))
}

fn discovered(wall: Wall, wt: WtId, repo: RepoId, top: &str, common: &str) -> Event {
    Event::new(
        wall,
        wt,
        EventKind::WorktreeDiscovered {
            repo,
            toplevel: Some(PathBuf::from(top)),
            gitdir: PathBuf::from(format!("{common}/worktrees/{wt}")),
            common_dir: PathBuf::from(common),
            is_bare: false,
            is_linked: false,
        },
    )
}

fn head_moved(wall: Wall, wt: WtId, sha_hex: &str, branch: &str, summary: &str) -> Event {
    Event::new(
        wall,
        wt,
        EventKind::HeadMoved {
            sha: Sha::new(sha_hex.to_string()).unwrap(),
            branch: Some(branch.to_string()),
            summary: summary.to_string(),
            author: "alice".to_string(),
        },
    )
}

/// Build a small two-worktree fixture: alpha/main and beta/feat.
fn fixture() -> (AppCore, mogitor_domain::Mono) {
    let mut core = AppCore::new();
    let t0 = now_mono();
    let wall = now_wall();

    core.apply(
        &discovered(
            wall,
            wt_alpha(),
            repo_alpha(),
            "/repos/alpha/main",
            "/repos/alpha/.git",
        ),
        t0,
    );
    core.apply(
        &discovered(
            wall,
            wt_beta(),
            repo_beta(),
            "/repos/beta/feat",
            "/repos/beta/.git",
        ),
        t0,
    );

    let t1 = t0 + Duration::from_secs(1);
    core.apply(
        &head_moved(
            wall,
            wt_alpha(),
            "abcdef0123456789abcdef0123456789abcdef01",
            "main",
            "wire it up",
        ),
        t1,
    );
    core.apply(
        &head_moved(
            wall,
            wt_beta(),
            "fedcba9876543210fedcba9876543210fedcba98",
            "feature/x",
            "feature work",
        ),
        t1,
    );

    let t2 = t0 + Duration::from_secs(2);
    core.apply(
        &Event::new(
            wall,
            wt_alpha(),
            EventKind::DiffStatChanged {
                stat: DiffStat {
                    files: 3,
                    insertions: 12,
                    deletions: 4,
                },
            },
        ),
        t2,
    );
    core.apply(
        &Event::new(
            wall,
            wt_beta(),
            EventKind::UpstreamCounted {
                upstream: Upstream {
                    ahead: 2,
                    behind: 0,
                },
            },
        ),
        t2,
    );

    (core, t0 + Duration::from_secs(3))
}

// ── tests ────────────────────────────────────────────────────────────────

#[test]
fn update_quit_emits_quit_command() {
    let (core, _now) = fixture();
    let mut ui = UiState::new();
    let cmd = ui.update(Action::Quit, &core);
    assert_eq!(cmd, Some(Command::Quit));
}

#[test]
fn cursor_clamps_to_visible_len() {
    let (core, _now) = fixture();
    let mut ui = UiState::new();
    let total = core.worktrees().count();
    assert!(total >= 2);

    // From cursor=0, Up stays at 0.
    ui.update(Action::Up, &core);
    assert_eq!(ui.cursor, 0);

    // Walk Down past the end; cursor must clamp at total-1.
    for _ in 0..(total + 5) {
        ui.update(Action::Down, &core);
    }
    assert_eq!(ui.cursor, total - 1);

    // Up again from the bottom should decrement, then End should snap back.
    ui.update(Action::Up, &core);
    assert_eq!(ui.cursor, total - 2);
    ui.update(Action::End, &core);
    assert_eq!(ui.cursor, total - 1);

    // Home → 0.
    ui.update(Action::Home, &core);
    assert_eq!(ui.cursor, 0);
}

#[test]
fn cycle_sort_walks_all_modes() {
    let (core, _now) = fixture();
    let mut ui = UiState::new();
    let start = ui.sort;
    let mut seen = vec![start];
    for _ in 0..(SortMode::ALL.len() - 1) {
        ui.update(Action::CycleSort, &core);
        seen.push(ui.sort);
    }

    // After a full cycle, we should have seen each mode exactly once.
    let mut sorted_seen = seen.clone();
    sorted_seen.sort_by_key(|m| SortMode::ALL.iter().position(|x| x == m).unwrap());
    let mut all_modes = SortMode::ALL.to_vec();
    all_modes.sort_by_key(|m| SortMode::ALL.iter().position(|x| x == m).unwrap());
    assert_eq!(sorted_seen, all_modes);

    // One more cycle wraps back to start.
    ui.update(Action::CycleSort, &core);
    assert_eq!(ui.sort, start);
}

#[test]
fn filter_narrows_visible_list() {
    let (core, now) = fixture();
    let mut ui = UiState::new();

    let unfiltered = ui.visible(&core, now);
    assert_eq!(unfiltered.len(), 2);

    // Filter on "main" — only alpha/main matches (repo basename "main" vs
    // beta's "feat"). The filter also matches the branch name "main".
    ui.update(Action::BeginFilter, &core);
    ui.update(Action::UpdateFilter("main".to_string()), &core);
    ui.update(Action::CommitFilter, &core);

    let filtered = ui.visible(&core, now);
    assert_eq!(
        filtered.len(),
        1,
        "filter 'main' should narrow to alpha/main"
    );
    assert_eq!(filtered[0], wt_alpha());
}

#[test]
fn pinned_floats_to_top() {
    let (core, now) = fixture();
    let mut ui = UiState::new();

    // Sort by Branch ascending — alpha branch is "main", beta is "feature/x".
    // Unpinned, beta sorts first ("feature" < "main").
    ui.update(Action::SetSort(SortMode::Branch), &core);
    let unpinned = ui.visible(&core, now);
    assert_eq!(unpinned.first().copied(), Some(wt_beta()));

    // Position the cursor on alpha and pin it.
    let alpha_idx = unpinned.iter().position(|id| *id == wt_alpha()).unwrap();
    ui.cursor = alpha_idx;
    ui.update(Action::PinSelected, &core);

    let pinned = ui.visible(&core, now);
    assert_eq!(
        pinned.first().copied(),
        Some(wt_alpha()),
        "pinned wt should float to the top regardless of sort"
    );
}

#[test]
fn secondary_panels_are_hidden_by_default_and_toggle_visible() {
    let (core, now) = fixture();
    let mut ui = UiState::new();

    assert_eq!(ui.focus, FocusedPane::Leaderboard);
    assert!(!ui.show_diff);
    assert!(!ui.show_log);

    let text = render_text(&core, &ui, now);
    assert!(
        text.contains("Leaderboard"),
        "default view should keep the leaderboard: {text}"
    );
    assert!(
        !text.contains("Diff"),
        "diff panel should start hidden: {text}"
    );
    assert!(
        !text.contains("Log"),
        "log panel should start hidden: {text}"
    );
    assert!(
        text.contains("activity"),
        "leaderboard should label the activity sparkline column: {text}"
    );
    assert!(
        text.contains("flags:L lock C conflict ^ahead A agent !watch"),
        "footer should decode compact row flags: {text}"
    );

    ui.update(Action::ToggleDiff, &core);
    assert!(ui.show_diff);
    assert_eq!(ui.focus, FocusedPane::Diff);
    let text = render_text(&core, &ui, now);
    assert!(
        text.contains("Diff"),
        "diff toggle should reveal the panel: {text}"
    );
    assert!(
        !text.contains("Log"),
        "log should remain independently hidden: {text}"
    );

    ui.update(Action::ToggleLog, &core);
    assert!(ui.show_log);
    assert_eq!(ui.focus, FocusedPane::Log);
    let text = render_text(&core, &ui, now);
    assert!(
        text.contains("Diff"),
        "diff should stay visible after log opens: {text}"
    );
    assert!(
        text.contains("Log"),
        "log toggle should reveal the event log: {text}"
    );

    ui.update(Action::ToggleLog, &core);
    assert!(!ui.show_log);
    assert_eq!(ui.focus, FocusedPane::Leaderboard);

    ui.update(Action::FocusPane(FocusedPane::Log), &core);
    assert!(ui.show_log, "focusing Log should reveal it when hidden");
    assert_eq!(ui.focus, FocusedPane::Log);

    ui.update(Action::FocusPane(FocusedPane::Diff), &core);
    ui.update(Action::ToggleDiff, &core);
    assert!(!ui.show_diff);
    assert_eq!(ui.focus, FocusedPane::Leaderboard);
}

#[test]
fn input_maps_panel_toggles_without_stealing_ctrl_d_scroll() {
    let ui = UiState::new();

    assert_eq!(
        mogitor_tui::input::translate(key('d', KeyModifiers::empty()), &ui),
        Some(Action::ToggleDiff)
    );
    assert_eq!(
        mogitor_tui::input::translate(key('l', KeyModifiers::empty()), &ui),
        Some(Action::ToggleLog)
    );
    assert_eq!(
        mogitor_tui::input::translate(key('d', KeyModifiers::CONTROL), &ui),
        Some(Action::PageDown)
    );
    assert_eq!(
        mogitor_tui::input::translate(key('3', KeyModifiers::empty()), &ui),
        Some(Action::FocusPane(FocusedPane::Log))
    );
}

#[test]
fn view_renders_to_test_backend() {
    let (core, now) = fixture();
    let ui = UiState::new();

    let text = render_text(&core, &ui, now);

    // Header + a couple of branch names + footer hint should all appear.
    assert!(
        text.contains("Leaderboard"),
        "missing 'Leaderboard' header in:\n{text}"
    );
    assert!(
        !text.contains("Diff"),
        "Diff should not render by default:\n{text}"
    );
    assert!(
        text.contains("worktree") && text.contains("activity") && text.contains("flags"),
        "leaderboard column labels should render by default:\n{text}"
    );
    assert!(
        text.contains("main"),
        "expected branch 'main' to appear: {text}"
    );
    assert!(
        text.contains("feature"),
        "expected branch 'feature/x' to appear: {text}"
    );
    assert!(
        text.contains("Live") || text.contains("sort:"),
        "footer mode/sort hint missing: {text}"
    );
}

// ── tiny helpers ─────────────────────────────────────────────────────────

fn render_text(core: &AppCore, ui: &UiState, now: mogitor_domain::Mono) -> String {
    let backend = TestBackend::new(120, 40);
    let mut term = Terminal::new(backend).unwrap();

    term.draw(|f| mogitor_tui::view::frame(f, core, ui, now))
        .unwrap();

    let buf = term.backend().buffer().clone();
    buffer_to_string(&buf)
}

fn key(c: char, modifiers: KeyModifiers) -> TermEvent {
    TermEvent::Key(KeyEvent {
        code: KeyCode::Char(c),
        modifiers,
        kind: KeyEventKind::Press,
        state: crossterm::event::KeyEventState::empty(),
    })
}

fn buffer_to_string(buf: &ratatui::buffer::Buffer) -> String {
    let area = buf.area();
    let mut out = String::with_capacity((area.width as usize + 1) * area.height as usize);
    for y in 0..area.height {
        for x in 0..area.width {
            let cell = buf.cell((x, y)).unwrap();
            out.push_str(cell.symbol());
        }
        out.push('\n');
    }
    out
}

// Compile-time sanity: SortMode::ALL has the expected number of variants
// and Mode is constructible via its variants. A future regression that drops
// these from the public surface will fail to compile this file.
const _: fn() = || {
    let _: [SortMode; 6] = SortMode::ALL;
    let _ = Mode::Live;
    let _ = Mode::Replay;
};
