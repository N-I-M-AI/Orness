use std::io::{self, IsTerminal, Stdout};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event as CrosstermEvent, KeyEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use orness_core::{InferenceProvider, ModelProfileRegistry, OrnessError, Result};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::mpsc;

use crate::app::{TuiApp, TuiOptions};
use crate::session::ChatSession;
use crate::ui::render_app;

/// Snapshot of terminal and TUI readiness used by `orness doctor` and CLI launch routing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuiReadiness {
    pub stdin_is_tty: bool,
    pub stdout_is_tty: bool,
    pub no_color_env: bool,
    pub color_enabled: bool,
    pub terminal_size: Option<(u16, u16)>,
}

impl TuiReadiness {
    /// Returns `true` when both stdin and stdout are attached to an interactive TTY.
    pub const fn interactive_tty(&self) -> bool {
        self.stdin_is_tty && self.stdout_is_tty
    }
}

/// Inspects current TTY, terminal dimensions, and `NO_COLOR` status without mutating terminal mode.
pub fn detect_tui_readiness(no_color_flag: bool) -> TuiReadiness {
    let stdin_is_tty = io::stdin().is_terminal();
    let stdout_is_tty = io::stdout().is_terminal();
    let no_color_env = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    let color_enabled = !no_color_flag && !no_color_env && stdout_is_tty;
    let terminal_size = if stdout_is_tty {
        crossterm::terminal::size().ok()
    } else {
        None
    };
    TuiReadiness {
        stdin_is_tty,
        stdout_is_tty,
        no_color_env,
        color_enabled,
        terminal_size,
    }
}

/// RAII terminal guard guaranteeing raw-mode exit, alternate-screen leave, bracketed-paste
/// disable, and cursor restore on normal exit, errors, and unwind.
struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode().map_err(|source| OrnessError::Io {
            path: PathBuf::from("tty"),
            source,
        })?;
        let mut stdout = io::stdout();
        if let Err(source) = execute!(stdout, EnterAlternateScreen, EnableBracketedPaste) {
            let _ = disable_raw_mode();
            return Err(OrnessError::Io {
                path: PathBuf::from("tty"),
                source,
            });
        }
        let backend = CrosstermBackend::new(stdout);
        let terminal = match Terminal::new(backend) {
            Ok(t) => t,
            Err(source) => {
                let mut out = io::stdout();
                let _ = execute!(out, DisableBracketedPaste, LeaveAlternateScreen);
                let _ = disable_raw_mode();
                return Err(OrnessError::Io {
                    path: PathBuf::from("tty"),
                    source,
                });
            }
        };
        Ok(Self { terminal })
    }

    fn terminal_mut(&mut self) -> &mut Terminal<CrosstermBackend<Stdout>> {
        &mut self.terminal
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            self.terminal.backend_mut(),
            DisableBracketedPaste,
            LeaveAlternateScreen
        );
        let _ = self.terminal.show_cursor();
    }
}

/// Launches the interactive Ratatui + Crossterm TUI session until the user exits.
pub async fn run_tui(
    provider: Arc<dyn InferenceProvider>,
    registry: &ModelProfileRegistry,
    session: &mut ChatSession,
    options: TuiOptions,
) -> Result<()> {
    let readiness = detect_tui_readiness(!options.theme.color_enabled());
    if !readiness.interactive_tty() {
        return Err(OrnessError::InvalidArgument(
            "Ratatui TUI requires an interactive TTY terminal; pass --no-tui for line-based REPL"
                .to_string(),
        ));
    }

    let mut guard = TerminalGuard::enter()?;
    let tick_ms = options.tick_rate_ms.clamp(16, 1000);
    let (mut app, mut app_rx) = TuiApp::new(provider, registry.clone(), session.clone(), options);
    app.spawn_health_check();

    // Dedicated event reader thread with clean atomic shutdown flag to avoid leaving dangling
    // stdin readers after raw mode ends.
    let stop_reader = Arc::new(AtomicBool::new(false));
    let reader_flag = Arc::clone(&stop_reader);
    let (term_tx, mut term_rx) = mpsc::unbounded_channel::<CrosstermEvent>();
    let reader_handle = std::thread::spawn(move || {
        while !reader_flag.load(Ordering::Relaxed) {
            match event::poll(Duration::from_millis(25)) {
                Ok(true) => match event::read() {
                    Ok(ev) => {
                        if term_tx.send(ev).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                },
                Ok(false) => {}
                Err(_) => break,
            }
        }
    });

    let mut ticker = tokio::time::interval(Duration::from_millis(tick_ms));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let loop_result: Result<()> = loop {
        if let Err(source) = guard
            .terminal_mut()
            .draw(|frame| render_app(frame, &mut app))
        {
            break Err(OrnessError::Io {
                path: PathBuf::from("tty"),
                source,
            });
        }

        if app.should_exit {
            break Ok(());
        }

        tokio::select! {
            _ = ticker.tick() => {
                app.on_tick();
            }
            maybe_app = app_rx.recv() => {
                if let Some(ev) = maybe_app {
                    app.handle_app_event(ev);
                    // Drain any immediately ready bursts to keep streaming silky-smooth.
                    while let Ok(next_ev) = app_rx.try_recv() {
                        app.handle_app_event(next_ev);
                    }
                }
            }
            maybe_term = term_rx.recv() => {
                match maybe_term {
                    Some(CrosstermEvent::Key(key)) => {
                        if key.kind == KeyEventKind::Press || key.kind == KeyEventKind::Repeat {
                            app.handle_key_event(key);
                        }
                    }
                    Some(CrosstermEvent::Paste(text)) => {
                        app.handle_paste(&text);
                    }
                    Some(CrosstermEvent::Resize(_, _)) => {
                        // Next draw call automatically recalculates layout & viewport bounds.
                    }
                    Some(_) => {}
                    None => break Ok(()),
                }
            }
        }
    };

    stop_reader.store(true, Ordering::Relaxed);
    *session = app.session;
    drop(guard);
    let _ = reader_handle.join();
    loop_result
}
