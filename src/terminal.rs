use std::io::{self, Stdout};
use std::time::Duration;

use crossterm::cursor::{Hide, Show};
use crossterm::event::{self, Event};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode, size,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;

use crate::limits;

pub type TuiTerminal = Terminal<CrosstermBackend<Stdout>>;

/// Cap a terminal area to the fixed resource limit (`160 × 48`).
pub fn cap_viewport(area: Rect) -> Rect {
    Rect {
        x: area.x,
        y: area.y,
        width: area.width.min(limits::MAX_VIEWPORT_COLS),
        height: area.height.min(limits::MAX_VIEWPORT_ROWS),
    }
}

/// Cap `(cols, rows)` dimensions to `(MAX_VIEWPORT_COLS, MAX_VIEWPORT_ROWS)`.
pub fn cap_size(cols: u16, rows: u16) -> Rect {
    Rect {
        x: 0,
        y: 0,
        width: cols.min(limits::MAX_VIEWPORT_COLS),
        height: rows.min(limits::MAX_VIEWPORT_ROWS),
    }
}

/// RAII guard that enters raw mode and the alternate screen on creation,
/// and restores cursor, raw mode, and alternate screen on normal return,
/// error return, and panic unwinding.
pub struct TerminalGuard {
    terminal: TuiTerminal,
    restored: bool,
}

impl TerminalGuard {
    pub fn enter() -> anyhow::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(err) = execute!(stdout, EnterAlternateScreen, Hide) {
            let _ = disable_raw_mode();
            return Err(err.into());
        }
        let backend = CrosstermBackend::new(stdout);
        let mut terminal = match Terminal::new(backend) {
            Ok(term) => term,
            Err(err) => {
                let mut stdout = io::stdout();
                let _ = execute!(stdout, Show, LeaveAlternateScreen);
                let _ = disable_raw_mode();
                return Err(err.into());
            }
        };
        let (cols, rows) = size().unwrap_or((80, 24));
        let _ = terminal.resize(cap_size(cols, rows));
        Ok(Self {
            terminal,
            restored: false,
        })
    }

    pub fn terminal_mut(&mut self) -> &mut TuiTerminal {
        &mut self.terminal
    }

    pub fn capped_size(&self) -> io::Result<Rect> {
        let (cols, rows) = size()?;
        Ok(cap_size(cols, rows))
    }

    pub fn resize_capped(&mut self, cols: u16, rows: u16) -> io::Result<Rect> {
        let capped = cap_size(cols, rows);
        self.terminal.resize(capped)?;
        Ok(capped)
    }

    pub fn restore(&mut self) {
        if self.restored {
            return;
        }
        self.restored = true;
        restore_terminal(self.terminal.backend_mut());
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

fn restore_terminal(stdout: &mut impl io::Write) {
    let _ = disable_raw_mode();
    let _ = execute!(stdout, Show, LeaveAlternateScreen);
}

/// Synchronously drain up to `max_events` pending Crossterm events without blocking.
pub fn drain_events(out: &mut Vec<Event>, max_events: usize) -> io::Result<()> {
    out.clear();
    for _ in 0..max_events {
        if !event::poll(Duration::ZERO)? {
            break;
        }
        out.push(event::read()?);
    }
    Ok(())
}
