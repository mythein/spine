//! The full-screen interface: `spine` with no command, at a terminal.
//!
//! It signs in, lists the slash commands as they are typed, runs `spine` commands with
//! their output in a transcript, and follows a run with a live bar. Every command it runs
//! is this same program, so what it shows is what the plain commands print.

mod app;
mod github;
mod jobs;
mod lists;
mod logo;
mod palette;
mod theme;
mod view;
mod watch;

use std::io;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyEventKind,
};
use ratatui::crossterm::execute;
use ratatui::DefaultTerminal;
use serde_json::Value;

use crate::commands::run::sanitize_run;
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

/// Open the full-screen Live Watch Dashboard directly for `spine run watch` / `spine run start --watch`.
/// Returns `Ok(Some(run))` if the run reached a terminal status while watching, or `Ok(None)` if detached.
pub fn watch_run(settings: &Settings, run_id: &str, interval: Duration) -> Result<Option<Value>> {
    let key = settings.require_credential()?.key;
    let mut poll_settings = settings.clone();
    poll_settings.poll_interval = interval.max(Duration::from_millis(500));

    let (tx, rx) = mpsc::channel();
    let handle = jobs::follow(
        poll_settings.clone(),
        key.clone(),
        run_id.to_string(),
        1,
        tx.clone(),
    );
    let theme = Theme::detect();
    let mut state = watch::WatchState::new(1, run_id.to_string(), true);
    let born = Instant::now();
    let auto_exit = std::env::var("SPINE_WATCH_AUTO_EXIT")
        .map(|v| v == "1")
        .unwrap_or(false);

    let mut terminal = ratatui::init();
    let loop_result = (|| -> io::Result<()> {
        loop {
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    jobs::Msg::Run { run, .. } => state.update_run(run),
                    jobs::Msg::Followed { error, .. } => {
                        state.ended = true;
                        if error.is_some() {
                            state.error = error;
                        }
                    }
                    jobs::Msg::Cancelled { result, .. } => match result {
                        Ok(run) => state.apply_cancel_ok(run),
                        Err(err) => state.apply_cancel_err(err),
                    },
                    _ => {}
                }
            }

            let spinner = view::spinner_frame(born);
            terminal.draw(|frame| watch::draw(frame, &state, &theme, spinner))?;

            if auto_exit && state.ended {
                break;
            }

            if event::poll(Duration::from_millis(80))? {
                if let Event::Key(k) = event::read()? {
                    if k.kind != KeyEventKind::Release {
                        match state.handle_key(k) {
                            watch::WatchAction::None => {}
                            watch::WatchAction::Detach | watch::WatchAction::Quit => break,
                            watch::WatchAction::RequestCancel => {
                                jobs::cancel_run(
                                    poll_settings.clone(),
                                    key.clone(),
                                    run_id.to_string(),
                                    1,
                                    tx.clone(),
                                );
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    })();

    handle.stop();
    ratatui::restore();

    loop_result
        .map_err(|error| CliError::new(format!("The terminal stopped answering: {error}")))?;
    let is_finished = state.is_finished();
    if let Some(error) = state.error.filter(|_| !is_finished) {
        return Err(CliError::new(error));
    }
    Ok(state
        .run
        .filter(crate::commands::run::finished)
        .map(|run| sanitize_run(&run)))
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
