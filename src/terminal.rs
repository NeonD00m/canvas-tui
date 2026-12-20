use std::io::{self, Stdout};
use std::time::Duration;

use crossterm::cursor::{Hide, Show};
use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event};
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
    mouse_enabled: bool,
    restored: bool,
}

impl TerminalGuard {
    #[allow(dead_code)]
    pub fn enter() -> anyhow::Result<Self> {
        Self::enter_with_mouse(false)
    }

    pub fn enter_with_mouse(mouse_enabled: bool) -> anyhow::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        let setup_res = if mouse_enabled {
            execute!(stdout, EnterAlternateScreen, Hide, EnableMouseCapture)
        } else {
            execute!(stdout, EnterAlternateScreen, Hide)
        };
        if let Err(err) = setup_res {
            let _ = disable_raw_mode();
            return Err(err.into());
        }
        let backend = CrosstermBackend::new(stdout);
        let mut terminal = match Terminal::new(backend) {
            Ok(term) => term,
            Err(err) => {
                let mut stdout = io::stdout();
                restore_terminal(&mut stdout, mouse_enabled);
                return Err(err.into());
            }
        };
        let (cols, rows) = size().unwrap_or((80, 24));
        let _ = terminal.resize(cap_size(cols, rows));
        Ok(Self {
            terminal,
            mouse_enabled,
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
        restore_terminal(self.terminal.backend_mut(), self.mouse_enabled);
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

fn restore_terminal(stdout: &mut impl io::Write, mouse_enabled: bool) {
    let _ = disable_raw_mode();
    if mouse_enabled {
        let _ = execute!(stdout, DisableMouseCapture, Show, LeaveAlternateScreen);
    } else {
        let _ = execute!(stdout, Show, LeaveAlternateScreen);
    }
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
