//! The full-screen interface: `spine` with no command, at a terminal.
//!
//! It signs in, lists the slash commands as they are typed, runs `spine` commands with
//! their output in a transcript, and follows a run with a live bar. Every command it runs
//! is this same program, so what it shows is what the plain commands print.

mod app;
mod jobs;
mod lists;
mod logo;
mod palette;
mod theme;
mod view;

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

pub fn run(settings: Settings) -> Result<()> {
    let theme = Theme::detect();
    let mut app = App::new(settings);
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
        app.width = terminal.size()?.width;
        terminal.draw(|frame| view::draw(frame, app, theme))?;
        // Short enough for the spinner and the elapsed time to move.
        if event::poll(Duration::from_millis(80))? {
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => app.key(key),
                Event::Paste(text) => app.paste(&text),
                _ => {}
            }
        }
    }
    Ok(())
}
