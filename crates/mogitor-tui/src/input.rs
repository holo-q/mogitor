//! Crossterm event → [`Action`].
//!
//! Per ARCHITECTURE.md §6, this is the *third and only* conversion point at
//! the UI boundary. The function is **pure on the event** and on the current
//! `UiState` (we read `editing_filter` to switch between two key tables).
//!
//! Keymap (subject to change; keep in sync with the footer hint in `view.rs`):
//!
//! | key                 | action                          |
//! |---------------------|---------------------------------|
//! | `q` / Esc / Ctrl-C  | Quit                            |
//! | `j` / Down          | Down                            |
//! | `k` / Up            | Up                              |
//! | `Ctrl-d` / PgDn     | PageDown                        |
//! | `Ctrl-u` / PgUp     | PageUp                          |
//! | `g` / Home          | Home                            |
//! | `G` / End           | End                             |
//! | `s`                 | CycleSort                       |
//! | `/`                 | BeginFilter                     |
//! | `p`                 | PinSelected                     |
//! | `P`                 | UnpinSelected                   |
//! | `d`                 | ToggleDiff                      |
//! | `l`                 | ToggleLog                       |
//! | `1`/`2`/`3`         | FocusPane(Leaderboard/Diff/Log) |
//! | `o`                 | OpenSelectedInLazygit           |
//! | `t`                 | JumpToSelectedTmuxPane          |
//! | `e`                 | OpenSelectedInEditor            |
//!
//! While `editing_filter`, all printable keys feed into the filter buffer;
//! Enter commits, Esc cancels, Backspace deletes the trailing char.

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::action::Action;
use crate::app::{FocusedPane, UiState};

/// Pure: translate a single `crossterm::event::Event` into an `Action`, or
/// `None` if the event is not bound. Filter-edit mode short-circuits to text
/// entry semantics.
pub fn translate(event: Event, ui: &UiState) -> Option<Action> {
    let Event::Key(KeyEvent {
        code,
        modifiers,
        kind,
        ..
    }) = event
    else {
        // Mouse / resize / paste — not bound today.
        return None;
    };

    // We only react to key Press events. Some terminals emit Release/Repeat
    // and we'd otherwise double-fire on every keystroke.
    if kind != KeyEventKind::Press {
        return None;
    }

    if ui.editing_filter {
        return translate_filter_edit(code, modifiers, &ui.filter_buf);
    }

    translate_normal(code, modifiers)
}

fn translate_normal(code: KeyCode, modifiers: KeyModifiers) -> Option<Action> {
    let ctrl = modifiers.contains(KeyModifiers::CONTROL);

    match code {
        // ── lifecycle ────────────────────────────────────────────────────
        KeyCode::Char('q') | KeyCode::Esc => Some(Action::Quit),
        KeyCode::Char('c') if ctrl => Some(Action::Quit),

        // ── cursor ───────────────────────────────────────────────────────
        KeyCode::Char('j') | KeyCode::Down => Some(Action::Down),
        KeyCode::Char('k') | KeyCode::Up => Some(Action::Up),
        KeyCode::Char('d') if ctrl => Some(Action::PageDown),
        KeyCode::Char('u') if ctrl => Some(Action::PageUp),
        KeyCode::PageDown => Some(Action::PageDown),
        KeyCode::PageUp => Some(Action::PageUp),
        KeyCode::Home | KeyCode::Char('g') => Some(Action::Home),
        KeyCode::End | KeyCode::Char('G') => Some(Action::End),

        // ── sort & filter ────────────────────────────────────────────────
        KeyCode::Char('s') => Some(Action::CycleSort),
        KeyCode::Char('/') => Some(Action::BeginFilter),

        // ── pinning ──────────────────────────────────────────────────────
        KeyCode::Char('p') => Some(Action::PinSelected),
        KeyCode::Char('P') => Some(Action::UnpinSelected),

        // ── pane focus ───────────────────────────────────────────────────
        KeyCode::Char('d') => Some(Action::ToggleDiff),
        KeyCode::Char('l') => Some(Action::ToggleLog),
        KeyCode::Char('1') => Some(Action::FocusPane(FocusedPane::Leaderboard)),
        KeyCode::Char('2') => Some(Action::FocusPane(FocusedPane::Diff)),
        KeyCode::Char('3') => Some(Action::FocusPane(FocusedPane::Log)),

        // ── side-effect intents ──────────────────────────────────────────
        KeyCode::Char('o') => Some(Action::OpenSelectedInLazygit),
        KeyCode::Char('t') => Some(Action::JumpToSelectedTmuxPane),
        KeyCode::Char('e') => Some(Action::OpenSelectedInEditor),

        _ => None,
    }
}

fn translate_filter_edit(code: KeyCode, _modifiers: KeyModifiers, buf: &str) -> Option<Action> {
    match code {
        KeyCode::Esc => Some(Action::CancelFilter),
        KeyCode::Enter => Some(Action::CommitFilter),
        KeyCode::Backspace => {
            let mut s = buf.to_string();
            s.pop();
            Some(Action::UpdateFilter(s))
        }
        KeyCode::Char(c) => {
            let mut s = buf.to_string();
            s.push(c);
            Some(Action::UpdateFilter(s))
        }
        _ => None,
    }
}
