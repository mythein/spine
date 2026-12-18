//! The full-screen interface: `spine` with no command, at a terminal.
//!
//! It signs in, opens the interactive Projects -> Experiences workspace, lists slash
//! commands as they are typed, runs `spine` commands with their output in a transcript,
//! and animates the Braille Mythein mascot from real session state.

mod app;
mod jobs;
mod lists;
mod logo;
mod mascot;
mod palette;
mod theme;
mod view;
mod watch;
mod workspace;

use std::io;
use std::time::{Duration, Instant};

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
    let mut last_tick = Instant::now();
    while !app.quit {
        app.pump();
        let size = terminal.size()?;
        app.width = size.width;
        let now = Instant::now();
        let dt = (now - last_tick).as_secs_f32();
        last_tick = now;
        app.tick_mascot(dt);
        terminal.draw(|frame| view::draw(frame, app, theme))?;
        let poll_ms = if app.mascot.reduced_motion || size.width < 50 {
            220
        } else {
            66
        };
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
