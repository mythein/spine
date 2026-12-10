//! `spine billing`: the prepaid balance, GPU prices and hourly usage.
//!
//! Spine bills GPU time in US dollars against a prepaid balance. Amounts
//! arrive both as integers (micro-dollars, GPU milliseconds) and as decimal
//! strings; sums are made from the integers, so they are exact.

use serde_json::{Map, Value};

use crate::cli::BillingCommand;
use crate::commands::{api_client, engine_error};
use crate::config::Settings;
use crate::error::{CliError, Result};
use crate::output::{
    cell, format_micros, format_size, format_time, object_rows, out, print_json, write_csv, yes_no,
    Format, TableView,
};
use crate::timeutil::usage_window;

const MILLISECONDS_PER_HOUR: i128 = 3_600_000;

pub fn run(command: BillingCommand, format: Format, settings: &Settings) -> Result<()> {
    match command {
        BillingCommand::Balance => balance(format, settings),
        BillingCommand::Prices => prices(format, settings),
        BillingCommand::Usage {
            starting_on,
            ending_before,
            csv,
        } => usage(
            &starting_on,
            &ending_before,
            csv.as_deref(),
            format,
            settings,
        ),
        BillingCommand::CheckpointStorage { csv } => {
            checkpoint_storage(csv.as_deref(), format, settings)
        }
    }
}

fn unexpected(what: &str, reason: &str) -> CliError {
    CliError::with_details(
        "The server returned an unexpected response",
        format!("{what}: {reason}"),
    )
}

fn balance(format: Format, settings: &Settings) -> Result<()> {
    let response = api_client(settings)?.get_json(&["v1", "billing", "balance"], &[])?;
    if format == Format::Json {
        print_json(&response);
        return Ok(());
    }
    // The exact integer first: it prints as dollars and cents, with further
    // digits only when the balance has them.
    let amount = match (response.get("balance_micros"), response.get("balance_usd")) {
        (Some(Value::Number(micros)), _) if micros.is_i64() => {
            format_micros(micros.as_i64().unwrap_or(0).into())
        }
        (_, Some(Value::String(text))) => text.clone(),
        _ => {
            return Err(unexpected(
                "the balance",
                "no balance_usd or balance_micros",
            ))
        }
    };
    let currency = cell(response.get("currency"), "USD");
    let mut view = TableView::new(&["Property", "Value"]);
    view.property("Balance", format!("{amount} {currency}"));
    view.print();
    Ok(())
}

fn prices(format: Format, settings: &Settings) -> Result<()> {
    let response = api_client(settings)?.get_json(&["v1", "billing", "prices"], &[])?;
    let rows = object_rows(response.get("prices"), "the price list")?;
    if format == Format::Json {
        print_json(&response);
        return Ok(());
    }
    let mut view =
        TableView::new(&["GPU type", "USD per GPU-hour", "Active"]).titled(match rows.len() {
            0 => "No GPU prices are listed".to_string(),
            count => format!("{count} GPU price(s)"),
        });
    for row in &rows {
        let active = row.get("active").and_then(Value::as_bool).unwrap_or(true);
        view.row([
            cell(row.get("gpu_type"), "-"),
            cell(row.get("usd_per_gpu_hour"), "-"),
            yes_no(active).to_string(),
        ]);
    }
    view.print();
    Ok(())
}

fn usage(
    starting_on: &str,
    ending_before: &str,
    csv: Option<&str>,
    format: Format,
    settings: &Settings,
) -> Result<()> {
    let (start, end) = usage_window(starting_on, ending_before)?;
    let response = api_client(settings)?.get_json(
        &["v1", "billing", "usage"],
        &[("starting_on", &start), ("ending_before", &end)],
    )?;
    let rows = object_rows(response.get("rows"), "the usage rows")?;

    if let Some(path) = csv {
        return write_csv(&rows, path);
    }
    if format == Format::Json {
        print_json(&response);
        return Ok(());
    }
    if rows.is_empty() {
        out("No billing usage in this window");
        return Ok(());
    }
    let mut view = TableView::new(&[
        "Hour (UTC)",
        "Usage",
        "GPU type",
        "Base model",
        "Session",
        "User",
        "GPU hours",
        "USD per GPU-hour",
        "Cost (USD)",
    ])
    .titled(format!(
        "{} hourly usage row(s) from {start} to {end}",
        rows.len()
    ));
    for row in &rows {
        view.row([
            cell(row.get("hour"), "-"),
            cell(row.get("usage_type"), "-"),
            cell(row.get("gpu_type"), "-"),
            cell(row.get("base_model"), "-"),
            cell(row.get("session_id"), "-"),
            cell(row.get("user_email").or(row.get("user_id")), "-"),
            cell(row.get("gpu_hours"), "-"),
            cell(row.get("usd_per_gpu_hour"), "-"),
            cell(row.get("cost_usd"), "-"),
        ]);
    }
    view.print();
    out(usage_total(&rows));
    Ok(())
}

/// The footer of the usage table, summed from the integer fields.
fn usage_total(rows: &[Map<String, Value>]) -> String {
    let sum = |field: &str| -> i128 {
        rows.iter()
            .filter_map(|row| row.get(field).and_then(Value::as_i64))
            .map(i128::from)
            .sum()
    };
    let gpu_milliseconds = sum("gpu_milliseconds");
    // GPU hours in millionths, rounded to the nearest.
    let gpu_hour_micros =
        (gpu_milliseconds * 1_000_000 + MILLISECONDS_PER_HOUR / 2) / MILLISECONDS_PER_HOUR;
    format!(
        "Total: {} GPU-hours, {} USD",
        format_micros(gpu_hour_micros),
        format_micros(sum("cost_micros"))
    )
}

fn checkpoint_storage(csv: Option<&str>, format: Format, settings: &Settings) -> Result<()> {
    let response = api_client(settings)?
        .get_json(&["v1", "checkpoints", "storage"], &[])
        .map_err(engine_error)?;
    let rows = object_rows(response.get("rows"), "the storage rows")?;

    if let Some(path) = csv {
        return write_csv(&rows, path);
    }
    if format == Format::Json {
        print_json(&response);
        return Ok(());
    }
    if rows.is_empty() {
        out("No checkpoints are stored");
        return Ok(());
    }
    let unsigned =
        |row: &Map<String, Value>, field: &str| row.get(field).and_then(Value::as_u64).unwrap_or(0);
    let title = match response.get("as_of").and_then(Value::as_str) {
        Some(as_of) => format!("Checkpoint storage as of {}", format_time(as_of)),
        None => "Checkpoint storage".to_string(),
    };
    let mut view = TableView::new(&["User", "Checkpoints", "Size"]).titled(title);
    let (mut count, mut bytes) = (0u64, 0u64);
    for row in &rows {
        count += unsigned(row, "checkpoint_count");
        bytes += unsigned(row, "size_bytes");
        view.row([
            cell(row.get("user_email").or(row.get("user_id")), "-"),
            unsigned(row, "checkpoint_count").to_string(),
            format_size(unsigned(row, "size_bytes")),
        ]);
    }
    view.print();
    out(format!(
        "Total: {count} checkpoint(s), {}",
        format_size(bytes)
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn totals_are_summed_from_the_integer_fields() {
        let rows = object_rows(
            Some(&json!([
                {"gpu_milliseconds": 3_600_000, "cost_micros": 2_500_000, "cost_usd": "ignored"},
                {"gpu_milliseconds": 1_800_000, "cost_micros": 1_250_000},
                {"gpu_milliseconds": 1, "cost_micros": 1}
            ])),
            "rows",
        )
        .unwrap();
        assert_eq!(usage_total(&rows), "Total: 1.50 GPU-hours, 3.750001 USD");
    }

    #[test]
    fn rows_without_the_integer_fields_do_not_break_the_total() {
        let rows = object_rows(Some(&json!([{"hour": "h"}])), "rows").unwrap();
        assert_eq!(usage_total(&rows), "Total: 0.00 GPU-hours, 0.00 USD");
    }
}
