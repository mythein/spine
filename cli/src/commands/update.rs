//! `spine update [--check]` command handler.

use serde_json::json;

use crate::config::Settings;
use crate::error::Result;
use crate::output::{out, print_json, Format};
use crate::update::{self, UpdateOutcome};

pub fn run(check: bool, background: bool, format: Format, settings: &Settings) -> Result<()> {
    if background {
        let _ = update::run_background_update(settings);
        return Ok(());
    }

    let outcome = update::run_interactive_update(settings, check)?;
    match format {
        Format::Json => match outcome {
            UpdateOutcome::UpToDate {
                current,
                latest,
                target,
            } => print_json(&json!({
                "current_version": current.to_string(),
                "latest_version": latest.to_string(),
                "update_available": false,
                "updated": false,
                "target": target,
            })),
            UpdateOutcome::Available {
                current,
                latest,
                target,
            } => print_json(&json!({
                "current_version": current.to_string(),
                "latest_version": latest.to_string(),
                "update_available": true,
                "updated": false,
                "target": target,
            })),
            UpdateOutcome::Updated { from, to, target } => print_json(&json!({
                "current_version": from.to_string(),
                "latest_version": to.to_string(),
                "update_available": true,
                "updated": true,
                "target": target,
            })),
        },
        Format::Table => match outcome {
            UpdateOutcome::UpToDate { current, .. } => {
                out(format!("spine v{current} is up to date."));
            }
            UpdateOutcome::Available {
                current, latest, ..
            } => {
                out(format!("Update available: v{current} -> v{latest}"));
                out("Run 'spine update' to install it.");
            }
            UpdateOutcome::Updated { from, to, .. } => {
                out(format!("Updated spine from v{from} to v{to}."));
            }
        },
    }
    Ok(())
}
