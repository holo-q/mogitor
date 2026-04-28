//! Owns the `ratatui` Terminal and runs the input/event/redraw select-loop.
//!
//! Per ARCHITECTURE.md §7 the TuiTask is one of the consumers on the
//! `broadcast::Sender<Event>`; it owns its own `AppCore` projection and emits
//! `Command`s to the bin via an `mpsc::Sender<Command>`. The reducer is in
//! `mogitor-tui::UiState::update` — bin only does plumbing.
//!
//! # Why spawn_blocking + mpsc instead of `crossterm::event::EventStream`
//!
//! `EventStream` requires `futures::StreamExt` (or `tokio_stream::StreamExt`)
//! to call `.next()`. Neither is in our `[workspace.dependencies]` and the
//! wiring spec forbids touching the workspace Cargo.toml from `bin`. The
//! ergonomics are equivalent: a dedicated blocking thread runs
//! `crossterm::event::poll` + `read` in a loop and pushes onto an mpsc
//! channel. The select! loop pulls from that channel exactly like it would
//! from a stream. Bonus: the blocking thread isolates `crossterm`'s OS-level
//! event loop from tokio's reactor.
//!
//! # Terminal restoration
//!
//! The terminal MUST be restored even on panic. We use a Drop-guard struct
//! whose destructor leaves raw mode, exits the alt screen, and disables
//! mouse capture. Without this, a panic mid-render would leave the user's
//! shell in raw-mode purgatory.

use std::io;
use std::time::Duration;

use anyhow::{Context, Result};
use crossterm::event::{
    DisableMouseCapture, EnableMouseCapture, Event as CrosstermEvent, KeyEvent,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use mogitor_domain::{now_mono, now_wall, wall_to_mono};
use mogitor_event::Event;
use mogitor_state::AppCore;
use mogitor_tui::{Action, Command, UiState, input, view};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

/// Drop-guard restoring the terminal back to cooked mode on scope exit. The
/// destructor swallows errors deliberately — there is nothing useful we can
/// do if `disable_raw_mode` fails during shutdown, and we'd rather complete
/// the rest of the cleanup than abort.
struct TermGuard;

impl TermGuard {
    fn install() -> Result<Self> {
        enable_raw_mode().context("enabling raw mode")?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen, EnableMouseCapture)
            .context("entering alt screen + enabling mouse capture")?;
        Ok(Self)
    }
}

impl Drop for TermGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let mut stdout = io::stdout();
        let _ = execute!(stdout, LeaveAlternateScreen, DisableMouseCapture);
    }
}

/// Run the foreground TUI task. Returns when the user quits, the cancel
/// token fires, or the broadcast channel closes.
///
/// `events` is the consumer end of the bus; `cmds` is the sender that pushes
/// side-effect requests to [`crate::cmd_dispatch`].
pub async fn run(
    mut events: broadcast::Receiver<Event>,
    cmds: mpsc::Sender<Command>,
    cancel: CancellationToken,
    roots: Vec<std::path::PathBuf>,
) -> Result<()> {
    let _guard = TermGuard::install()?;

    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend).context("constructing ratatui Terminal")?;
    terminal.hide_cursor().ok();

    let mut core = AppCore::new();
    let mut ui = UiState::new();
    ui.roots = roots;

    // Input pump: a dedicated blocking thread feeds an mpsc. See module-level
    // comment for the rationale (no `futures` / `tokio-stream` available).
    let (input_tx, mut input_rx) = mpsc::channel::<CrosstermEvent>(256);
    let input_cancel = cancel.clone();
    let input_handle = std::thread::spawn(move || run_input_pump(input_tx, input_cancel));

    // Tick interval drives Action::Tick — heat decay needs a heartbeat so the
    // leaderboard fades on idle event streams.
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    // Initial render so the user sees an empty leaderboard while watchers warm up.
    redraw(&mut terminal, &core, &ui)?;

    loop {
        tokio::select! {
            biased;

            _ = cancel.cancelled() => {
                tracing::debug!("tui_task: cancelled");
                break;
            }

            recv = events.recv() => {
                match recv {
                    Ok(e) => {
                        // Project the event's wall-clock time onto the
                        // monotonic clock so heat-decay reflects when the
                        // fact actually happened, not when we received it.
                        // For live events `e.at == now_wall` so this is
                        // equivalent to `now_mono`; for snapshot-prologue
                        // facts (HeadMoved with the real commit time, often
                        // months old) the event_mono lands far in the past
                        // and Heat decays to ~0 before adding.
                        let event_mono = wall_to_mono(e.at, now_wall(), now_mono());
                        core.apply(&e, event_mono);
                        redraw(&mut terminal, &core, &ui)?;
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        // Reducer is fine missing an event (each event is
                        // self-contained), but we surface it for observability.
                        tracing::warn!(skipped = n, "tui_task: broadcast lagged");
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        tracing::debug!("tui_task: event bus closed");
                        break;
                    }
                }
            }

            ce = input_rx.recv() => {
                let Some(ce) = ce else {
                    tracing::debug!("tui_task: input pump terminated");
                    break;
                };
                if let Some(action) = input::translate(ce, &ui) {
                    let cmd = ui.update(action, &core);
                    if let Some(cmd) = cmd {
                        // Local short-circuit on Quit so we don't depend on
                        // cmd_dispatch picking it up (race during shutdown).
                        let is_quit = matches!(cmd, Command::Quit);
                        let _ = cmds.send(cmd).await;
                        if is_quit {
                            cancel.cancel();
                            break;
                        }
                    }
                    redraw(&mut terminal, &core, &ui)?;
                }
            }

            _ = tick.tick() => {
                // Pure UI bookkeeping; never emits a Command per
                // mogitor-tui::action::Action::Tick docs.
                let _ = ui.update(Action::Tick, &core);
                redraw(&mut terminal, &core, &ui)?;
            }
        }
    }

    // Best-effort: stop the input pump. The thread polls cancel directly so
    // it will exit on its own; we just don't wait too long for it.
    cancel.cancel();
    drop(input_rx);
    let _ = input_handle.join();

    Ok(())
}

fn redraw(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    core: &AppCore,
    ui: &UiState,
) -> Result<()> {
    let now = now_mono();
    terminal
        .draw(|f| view::frame(f, core, ui, now))
        .context("drawing frame")?;
    Ok(())
}

/// Blocking input pump. Polls `crossterm::event::poll` with a short timeout
/// so we can periodically check `cancel`. On any read error we tracing-warn
/// and exit; the main loop will then break on `input_rx.recv() -> None`.
///
/// Filtering at the source: we drop key Release events so the channel doesn't
/// fill up with noise from terminals that emit them. The reducer also filters
/// in `input::translate`, but doing it here too saves a context switch.
fn run_input_pump(tx: mpsc::Sender<CrosstermEvent>, cancel: CancellationToken) {
    while !cancel.is_cancelled() {
        match crossterm::event::poll(Duration::from_millis(100)) {
            Ok(true) => match crossterm::event::read() {
                Ok(ev) => {
                    if is_droppable(&ev) {
                        continue;
                    }
                    if tx.blocking_send(ev).is_err() {
                        // Receiver dropped: main loop exited.
                        return;
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "crossterm::event::read failed");
                    return;
                }
            },
            Ok(false) => continue,
            Err(e) => {
                tracing::warn!(error = %e, "crossterm::event::poll failed");
                return;
            }
        }
    }
}

/// Filter Release/Repeat key events at the source so the input channel stays
/// small. The reducer ignores them anyway, but without this every keystroke
/// would push 2-3 events through the mpsc.
fn is_droppable(ev: &CrosstermEvent) -> bool {
    if let CrosstermEvent::Key(KeyEvent { kind, .. }) = ev {
        return *kind != crossterm::event::KeyEventKind::Press;
    }
    false
}
