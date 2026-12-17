//! `spine`: the command-line tool for the Spine training and serving API.

mod cli;
mod commands;
mod config;
mod credentials;
mod download;
mod error;
mod http;
mod imports;
mod output;
mod paths;
mod prompt;
mod timeutil;
mod tui;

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
    let format = cli.format;
    let Some(command) = cli.command else {
        // Bare `spine` at a terminal is the full-screen interface. Piped or scripted, it is
        // the usage error it always was.
        if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
            return tui::run(settings);
        }
        Cli::command().subcommand_required(true).get_matches();
        return Err(crate::error::CliError {
            message: String::new(),
            details: None,
            exit_code: 2,
        });
    };
    match command {
        Command::Auth(command) => commands::auth::run(command, format, &settings),
        Command::Billing(command) => commands::billing::run(command, format, &settings),
        Command::Checkpoint(command) => commands::checkpoint::run(command, format, &settings),
        Command::Session(command) => commands::session::run(command, format, &settings),
        Command::Task(command) => commands::task::run(command, format, &settings),
        Command::Run(command) => commands::run::run(command, format, &settings),
        Command::Model(command) => commands::model::run(command, format, &settings),
        Command::Github(command) => commands::github::run(command, format, &settings),
        Command::Version => {
            let version = env!("CARGO_PKG_VERSION");
            match format {
                Format::Json => print_json(&json!({"version": version})),
                Format::Table => out(format!("spine {version}")),
            }
            Ok(())
        }
    }
}
