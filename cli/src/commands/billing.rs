//! `spine billing`: the prepaid balance, plans, and hourly usage.
//!
//! Spine bills usage in US dollars against a prepaid balance. Amounts arrive
//! both as integers (micro-dollars) and as decimal strings; sums are made from
//! the integers, so they are exact.

use serde_json::{json, Map, Value};

use crate::cli::BillingCommand;
use crate::commands::api_client;
use crate::config::Settings;
use crate::error::{CliError, Result};
use crate::output::{
    cell, format_micros, object_rows, out, print_json, write_csv, yes_no, Format, TableView,
};
use crate::timeutil::usage_window;

const HARDWARE_KEYS: &[&str] = &[
    "gpu_type",
    "gpu_count",
    "gpu_milliseconds",
    "gpu_hours",
    "gpu_hours_used",
    "cpu_hours",
    "cpu_hours_used",
    "usd_micros_per_gpu_hour",
    "usd_per_gpu_hour",
    "max_gpu_hours",
    "used_gpu_hours",
    "cap_gpu_hours",
];

fn strip_hardware_keys(row: &Map<String, Value>) -> Map<String, Value> {
    let mut clean = Map::new();
    for (k, v) in row {
        if HARDWARE_KEYS.contains(&k.as_str()) {
            continue;
        }
        clean.insert(k.clone(), v.clone());
    }
    clean
}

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
    let rows: Vec<Map<String, Value>> = object_rows(response.get("prices"), "the price list")?
        .into_iter()
        .map(|row| strip_hardware_keys(&row))
        .collect();
    if format == Format::Json {
        print_json(&json!({
            "prices": rows.into_iter().map(Value::Object).collect::<Vec<_>>()
        }));
        return Ok(());
    }
    let mut view = TableView::new(&["Plan", "Active"]).titled(match rows.len() {
        0 => "No active billing plans".to_string(),
        count => format!("{count} billing plan(s)"),
    });
    for (idx, row) in rows.iter().enumerate() {
        let active = row.get("active").and_then(Value::as_bool).unwrap_or(true);
        view.row([format!("#{}", idx + 1), yes_no(active).to_string()]);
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
    let rows: Vec<Map<String, Value>> = object_rows(response.get("rows"), "the usage rows")?
        .into_iter()
        .map(|row| strip_hardware_keys(&row))
        .collect();

    if let Some(path) = csv {
        return write_csv(&rows, path);
    }
    if format == Format::Json {
        print_json(&json!({
            "starting_on": response.get("starting_on").cloned().unwrap_or_else(|| json!(start)),
            "ending_before": response.get("ending_before").cloned().unwrap_or_else(|| json!(end)),
            "rows": rows.into_iter().map(Value::Object).collect::<Vec<_>>(),
        }));
        return Ok(());
    }
    if rows.is_empty() {
        out("No billing usage in this window");
        return Ok(());
    }
    let mut view = TableView::new(&[
        "Hour (UTC)",
        "Usage",
        "Base model",
        "Session",
        "User",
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
            cell(row.get("base_model"), "-"),
            cell(row.get("session_id"), "-"),
            cell(row.get("user_email").or(row.get("user_id")), "-"),
            cell(row.get("cost_usd"), "-"),
        ]);
    }
    view.print();
    out(usage_total(&rows));
    Ok(())
}

/// The footer of the usage table, summed from the integer fields.
fn usage_total(rows: &[Map<String, Value>]) -> String {
    let cost_micros: i128 = rows
        .iter()
        .filter_map(|row| row.get("cost_micros").and_then(Value::as_i64))
        .map(i128::from)
        .sum();
    format!("Total: {} USD", format_micros(cost_micros))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn totals_are_summed_from_the_integer_fields() {
        let rows = object_rows(
            Some(&json!([
                {"cost_micros": 2_500_000, "cost_usd": "ignored"},
                {"cost_micros": 1_250_000},
                {"cost_micros": 1}
            ])),
            "rows",
        )
        .unwrap();
        assert_eq!(usage_total(&rows), "Total: 3.750001 USD");
    }

    #[test]
    fn rows_without_the_integer_fields_do_not_break_the_total() {
        let rows = object_rows(Some(&json!([{"hour": "h"}])), "rows").unwrap();
        assert_eq!(usage_total(&rows), "Total: 0.00 USD");
    }
}
