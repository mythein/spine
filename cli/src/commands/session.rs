//! `spine session`: sessions of the training engine.

use std::path::PathBuf;

use serde::Deserialize;
use serde_json::json;

use crate::cli::SessionCommand;
use crate::commands::{api_client, engine_error, poll_until_ready, Poll, JOB_WAIT_LIMIT};
use crate::config::Settings;
use crate::download::fetch_to_file;
use crate::error::{CliError, Result};
use crate::http::{decode, download_agent};
use crate::output::{format_size, note, out, print_json, Format, TableView};

pub fn run(command: SessionCommand, format: Format, settings: &Settings) -> Result<()> {
    match command {
        SessionCommand::ExportTrace {
            session_id,
            output,
            url_only,
        } => export_trace(&session_id, output, url_only, format, settings),
    }
}

/// `GET /v1/sessions/{id}/trace_export`: the state of the export job.
#[derive(Debug, Deserialize)]
struct TraceExport {
    status: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

fn export_trace(
    session_id: &str,
    output: Option<PathBuf>,
    url_only: bool,
    format: Format,
    settings: &Settings,
) -> Result<()> {
    if session_id.trim().is_empty() {
        return Err(CliError::new("The session ID must not be empty"));
    }
    // Decide where the file goes before asking the server to build it.
    let destination = match (&output, url_only) {
        (_, true) => None,
        (Some(path), false) => Some(path.clone()),
        (None, false) => Some(default_trace_path(session_id)?),
    };

    let client = api_client(settings)?;
    let segments = ["v1", "sessions", session_id, "trace_export"];
    let url = poll_until_ready(
        settings.poll_interval,
        JOB_WAIT_LIMIT,
        "the trace export",
        || {
            let response = client.get_json(&segments, &[]).map_err(engine_error)?;
            let export: TraceExport = decode(&response, "the trace export")?;
            match export.status.as_str() {
                "ready" => export.url.map(Poll::Ready).ok_or_else(|| {
                    CliError::with_details(
                        "The server returned an unexpected response",
                        "the trace export is ready but carries no url",
                    )
                }),
                "pending" => Ok(Poll::Pending),
                "failed" => Err(CliError::with_details(
                    format!("The trace export failed for session {session_id}"),
                    export
                        .error
                        .unwrap_or_else(|| "The server gave no reason.".into()),
                )),
                other => Err(CliError::with_details(
                    "The server returned an unexpected response",
                    format!("unknown trace export status '{other}'"),
                )),
            }
        },
        || {
            if format == Format::Table {
                note(format!(
                    "Building the trace for session {session_id} (this can take a while)..."
                ));
            }
        },
    )?;

    let Some(destination) = destination else {
        match format {
            Format::Json => print_json(&json!({"session_id": session_id, "url": url})),
            // The bare link, so it can be used in command substitution.
            Format::Table => out(url),
        }
        return Ok(());
    };

    if let Some(parent) = destination.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                CliError::with_details(
                    "Could not create the output directory",
                    format!("{}: {e}", parent.display()),
                )
            })?;
        }
    }
    let written = fetch_to_file(
        &download_agent(),
        &url,
        &destination,
        "the trace",
        format == Format::Table,
    )?;
    let shown = destination.display().to_string();
    match format {
        Format::Json => print_json(&json!({
            "session_id": session_id,
            "destination": shown,
            "file_size_bytes": written,
        })),
        Format::Table => {
            let mut view = TableView::properties(format!("Trace export: {session_id}"));
            view.property("Session ID", session_id);
            view.property("Saved to", shown);
            view.property("Size", format_size(written));
            view.print();
        }
    }
    Ok(())
}

/// `./<session id>.trace`, when the id can serve as a file name.
fn default_trace_path(session_id: &str) -> Result<PathBuf> {
    let usable = session_id != "."
        && session_id != ".."
        && !session_id
            .chars()
            .any(|c| c == '/' || c == '\\' || c.is_control());
    if !usable {
        return Err(CliError::with_details(
            "Cannot derive a file name from this session ID",
            "Choose the file with --output.",
        ));
    }
    Ok(PathBuf::from(format!("{session_id}.trace")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_file_is_named_after_the_session() {
        assert_eq!(
            default_trace_path("sess-1").unwrap(),
            PathBuf::from("sess-1.trace")
        );
    }

    #[test]
    fn ids_that_are_not_file_names_need_an_explicit_output() {
        for bad in ["..", "a/b", "a\\b", "."] {
            assert!(default_trace_path(bad).is_err(), "{bad}");
        }
    }
}
