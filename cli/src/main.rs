//! `spine`: the command-line tool for the Spine training and serving API.

mod cli;
mod commands;
mod config;
mod consent;
mod credentials;
mod error;
mod http;
mod imports;
mod opaque;
mod output;
mod prompt;
mod timeutil;
mod tui;
mod update;

use std::io::IsTerminal;
use std::process::ExitCode;

use clap::{CommandFactory, Parser};
use serde_json::json;

use crate::cli::{Cli, Command};
use crate::config::Settings;
use crate::error::Result;
use crate::output::{note, out, print_json, Format};

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if !error.message.is_empty() {
                note(format!("Error: {}", error.message));
            }
            if let Some(details) = &error.details {
                note(details);
            }
            ExitCode::from(u8::try_from(error.exit_code).unwrap_or(1))
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    let settings = Settings::from_env();
    let format = if cli.json { Format::Json } else { cli.format };
    let Some(command) = cli.command else {
        // Bare `spine` at a terminal is the full-screen interface. Piped or scripted, it is
        // the usage error it always was.
        if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
            return tui::run(settings, cli.accept_terms);
        }
        Cli::command().subcommand_required(true).get_matches();
        return Err(crate::error::CliError {
            message: String::new(),
            details: None,
            exit_code: 2,
        });
    };
    if consent::command_requires_consent(&command) {
        consent::ensure_cli_consent(&settings, cli.accept_terms)?;
    }
    let auto_update = update::is_cli_auto_update_allowed(
        &command,
        format,
        &settings,
        std::io::stdout().is_terminal(),
    );
    if auto_update {
        update::maybe_spawn_background_update(&settings);
    }

    let result = match command {
        Command::Project(command) => commands::project::run(command, format, &settings),
        Command::Experience(command) => commands::experience::run(command, format, &settings),
        Command::Decide {
            id,
            state,
            taken,
            effort,
            session_id,
            reset_session,
            feedback,
        } => commands::experience::run_top_decide(
            id,
            commands::experience::DecideInput {
                state,
                taken,
                effort,
                session_id,
                reset_session,
                feedback,
            },
            format,
            &settings,
        ),
        Command::Ask { id, question } => {
            commands::experience::run_top_ask(id, question, format, &settings)
        }
        Command::Outcome {
            decision_id,
            reward,
            outcome,
        } => commands::experience::run_top_outcome(decision_id, reward, outcome, format, &settings),
        Command::Auth(command) => commands::auth::run(command, format, &settings),
        Command::Org(command) => commands::org::run(command, format, &settings),
        Command::Usage { days } => commands::usage::run(days, format, &settings),
        Command::Billing(command) => commands::billing::run(command, format, &settings),
        Command::Mcp => commands::mcp::run(&settings),
        Command::Update { check, background } => {
            commands::update::run(check, background, format, &settings)
        }
        Command::Version => {
            let version = env!("CARGO_PKG_VERSION");
            match format {
                Format::Json => print_json(&json!({"version": version})),
                Format::Table => out(format!("spine {version}")),
            }
            Ok(())
        }
    };

    if auto_update && result.is_ok() {
        if let Some(notice) = update::cached_cli_notice(&settings) {
            note(notice);
        }
    }

    result
}
