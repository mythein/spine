//! The full-screen interface: `spine` with no command, at a terminal.
//!
//! It signs in, opens the interactive Projects -> Experiences workspace, lists slash
//! commands as they are typed, runs `spine` commands with their output in a transcript,
//! and opens the live Braille training dashboard for active experiences.

mod app;
mod jobs;
mod lists;
mod logo;
mod palette;
mod theme;
mod view;
mod watch;
mod workspace;

use std::io;
use std::time::Duration;

use ratatui::crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyEventKind,
};
use ratatui::crossterm::execute;
use ratatui::DefaultTerminal;

use crate::config::Settings;
use crate::error::{CliError, Result};

pub use app::App;
pub use theme::Theme;
pub(crate) use watch::{
    fmt_compact_count, fmt_duration_compact, fmt_rate, fmt_score, fmt_signed, TrainingMetrics,
};

pub fn run(settings: Settings) -> Result<()> {
    let theme = Theme::detect();
    let mut app = App::new(settings);
    app.start_auto_update();
    // `init` also restores the terminal if anything panics.
    let mut terminal = ratatui::init();
    let _ = execute!(io::stdout(), EnableBracketedPaste);
    let result = event_loop(&mut terminal, &mut app, &theme);
    app.shutdown();
    let _ = execute!(io::stdout(), DisableBracketedPaste);
    ratatui::restore();
    result.map_err(|error| CliError::new(format!("The terminal stopped answering: {error}")))
}

fn event_loop(terminal: &mut DefaultTerminal, app: &mut App, theme: &Theme) -> io::Result<()> {
    while !app.quit {
        app.pump();
        let size = terminal.size()?;
        app.width = size.width;
        terminal.draw(|frame| view::draw(frame, app, theme))?;
        let poll_ms = app.poll_interval_ms();
        if event::poll(Duration::from_millis(poll_ms))? {
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => app.key(key),
                Event::Paste(text) => app.paste(&text),
                _ => {}
            }
        }
    }
    Ok(())
}
