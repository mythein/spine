//! `spine run`: training runs and how far they are.
//!
//! A run trains a model for one task. It is the same run in the web console
//! and here: start it in one and follow it in the other. `watch` asks the
//! API every few seconds and draws a progress bar until the run ends.

use std::io::{self, IsTerminal, Write};
use std::thread::sleep;
use std::time::Duration;

use serde_json::{json, Value};

use crate::cli::RunCommand;
use crate::commands::api_client;
use crate::config::Settings;
use crate::error::{CliError, Result};
use crate::http::ApiClient;
use crate::output::{cell, format_time, note, object_rows, out, print_json, Format, TableView};
use crate::prompt::confirm;

const BAR_WIDTH: usize = 24;

pub fn run(command: RunCommand, format: Format, settings: &Settings) -> Result<()> {
    let client = api_client(settings)?;
    match command {
        RunCommand::List { task } => list(&client, task.as_deref(), format),
        RunCommand::Start {
            task_id,
            world_id,
            max_gpu_hours,
            profile,
            watch,
            interval,
        } => {
            let hours = budget(&max_gpu_hours)?;
            let mut body = json!({"task_id": task_id, "max_gpu_hours": hours});
            // "balanced" is what the platform does without the field: it is left out, as the SDK
            // does, so that an older platform accepts the request.
            if let Some(profile) = profile.filter(|p| p.as_str() != "balanced") {
                body["profile"] = json!(profile);
            }
            if let Some(id) = &world_id {
                body["world_id"] = super::task::world_id(id)?;
            }
            let started = client.send_json("POST", &["v1", "runs"], Some(&body))?;
            let run_id = cell(started.get("id"), "");
            if watch {
                note(format!("Started run {run_id}."));
                return follow(&client, &run_id, interval, format);
            }
            match format {
                Format::Json => print_json(&sanitize_run(&started)),
                Format::Table => {
                    out(format!("Started run {run_id}."));
                    out(format!("Follow it with 'spine run watch {run_id}'."));
                }
            }
            Ok(())
        }
        RunCommand::Info { run_id } => {
            let run = client.get_json(&["v1", "runs", &run_id], &[])?;
            show(&run, format);
            Ok(())
        }
        RunCommand::Watch { run_id, interval } => follow(&client, &run_id, interval, format),
        RunCommand::Cancel { run_id, yes } => {
            if !yes && !confirm(&format!("Cancel run {run_id}?")) {
                note("Nothing was cancelled.");
                return Ok(());
            }
            let run = client.send_json("POST", &["v1", "runs", &run_id, "cancel"], None)?;
            match format {
                Format::Json => print_json(&sanitize_run(&run)),
                Format::Table => out(match run.get("status").and_then(Value::as_str) {
                    Some("cancelled") => format!("Run {run_id} is cancelled."),
                    _ => format!("Run {run_id} was asked to stop. It stops at its next step."),
                }),
            }
            Ok(())
        }
    }
}

/// GPU-hours as the server takes them: a number above 0, with at most four decimals.
fn budget(raw: &str) -> Result<String> {
    let text = raw.trim();
    let well_formed = !text.is_empty()
        && text.chars().all(|c| c.is_ascii_digit() || c == '.')
        && text.matches('.').count() <= 1
        && text
            .split('.')
            .nth(1)
            .is_none_or(|d| (1..=4).contains(&d.len()));
    match text.parse::<f64>() {
        Ok(hours) if well_formed && hours > 0.0 && hours <= 1000.0 => Ok(text.to_string()),
        _ => Err(CliError::with_details(
            "--max-gpu-hours is not a usable budget",
            "Give a number above 0 and at most 1000, with at most four decimals, such as 0.5.",
        )),
    }
}

pub(crate) fn stage_label(stage: &str) -> &str {
    match stage {
        "queued" => "Queued",
        "preparing" => "Getting ready",
        "planning" => "Planning",
        "building" => "Building",
        "checking" => "Validating",
        "training" => "Training",
        "evaluating" => "Evaluating",
        "packaging" => "Packaging",
        "done" => "Done",
        other => other,
    }
}

pub(crate) fn status_label(status: &str) -> &str {
    match status {
        "queued" => "Queued",
        "running" => "Running",
        "succeeded" => "Finished",
        "failed" => "Failed",
        "cancelled" => "Cancelled",
        other => other,
    }
}

fn origin(value: Option<&Value>) -> &'static str {
    match value.and_then(Value::as_str) {
        Some("console") => "Console",
        Some("api_key") => "CLI",
        _ => "",
    }
}

pub(crate) fn percent(run: &Value) -> u64 {
    run.get("progress")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(100)
}

/// `[############------------]  50%`
pub fn bar(percent: u64) -> String {
    let filled = (percent.min(100) as usize * BAR_WIDTH) / 100;
    format!(
        "[{}{}] {:>3}%",
        "#".repeat(filled),
        "-".repeat(BAR_WIDTH - filled),
        percent.min(100)
    )
}

pub(crate) fn finished(run: &Value) -> bool {
    matches!(
        run.get("status").and_then(Value::as_str),
        Some("succeeded" | "failed" | "cancelled")
    )
}

/// The hours a run used: GPU-hours on a GPU, CPU-hours on the host. A run on the host used
/// no GPU time, so it shows no GPU-hours line unless a platform from before says otherwise.
pub(crate) fn hours_used(view: &mut TableView, figures: &Value) {
    let cpu = figures.get("cpu_hours").and_then(Value::as_f64);
    let gpu = figures.get("gpu_hours").and_then(Value::as_f64);
    if let Some(hours) = gpu.filter(|h| *h > 0.0 || cpu.is_none()) {
        view.property(
            "GPU-hours used",
            number(Some(&json!(hours))).unwrap_or_default(),
        );
    }
    if let Some(hours) = cpu.filter(|h| *h > 0.0) {
        view.property(
            "CPU-hours used",
            number(Some(&json!(hours))).unwrap_or_default(),
        );
    }
}

fn number(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_f64).map(|n| {
        let text = format!("{n:.4}");
        let text = text.trim_end_matches('0').trim_end_matches('.');
        if text.is_empty() || text == "-" {
            "0".to_string()
        } else {
            text.to_string()
        }
    })
}

fn list(client: &ApiClient, task: Option<&str>, format: Format) -> Result<()> {
    let query: Vec<(&str, &str)> = task.map(|t| ("task_id", t)).into_iter().collect();
    let mut response = client.get_json(&["v1", "runs"], &query)?;
    if let Some(runs) = response.get_mut("runs").and_then(Value::as_array_mut) {
        for run in runs.iter_mut() {
            *run = sanitize_run(run);
        }
    }
    let rows = object_rows(response.get("runs"), "the run list")?;
    if format == Format::Json {
        if let Some(obj) = response.as_object_mut() {
            obj.retain(|key, _| matches!(key.as_str(), "runs" | "training_open"));
        }
        print_json(&response);
        return Ok(());
    }
    let open = response
        .get("training_open")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut view = TableView::new(&[
        "Run ID",
        "Task",
        "Status",
        "Progress",
        "Started from",
        "Created",
    ])
    .titled(match (rows.len(), open) {
        (0, true) => {
            "No runs yet. Start one with 'spine run start TASK_ID --max-gpu-hours N'".to_string()
        }
        (0, false) => "No runs yet. Training is not open yet.".to_string(),
        (count, _) => format!("{count} run(s)"),
    });
    for row in &rows {
        let row = Value::Object(row.clone());
        let status = cell(row.get("status"), "");
        let stage = cell(row.get("stage"), "");
        view.row([
            cell(row.get("id"), ""),
            cell(row.get("task_name"), ""),
            if status == "running" {
                stage_label(&stage).to_string()
            } else {
                status_label(&status).to_string()
            },
            bar(percent(&row)),
            origin(row.get("created_via")).to_string(),
            format_time(&cell(row.get("created_at"), "")),
        ]);
    }
    view.print();
    Ok(())
}

const PUBLIC_RUN_FIELDS: &[&str] = &[
    "id",
    "task_id",
    "task_name",
    "world_id",
    "status",
    "stage",
    "progress",
    "message",
    "max_gpu_hours",
    "profile",
    "cancel_requested",
    "result",
    "model_id",
    "stages",
    "created_via",
    "created_by",
    "created_at",
    "started_at",
    "finished_at",
    "updated_at",
];

const PUBLIC_RUN_RESULT_FIELDS: &[&str] = &[
    "verdict",
    "policy_score",
    "baseline_score",
    "difference",
    "margin",
    "scenarios",
    "gpu_hours",
    "cpu_hours",
    "reason",
    "questions",
];

pub(crate) fn sanitize_run(run: &Value) -> Value {
    let Some(map) = run.as_object() else {
        return json!({});
    };
    let mut clean = serde_json::Map::new();
    for key in PUBLIC_RUN_FIELDS {
        if let Some(val) = map.get(*key) {
            if *key == "world_id"
                && !val
                    .as_str()
                    .is_some_and(|s| super::task::world_id(s).is_ok())
            {
                continue;
            }
            if *key == "message"
                && !val.is_null()
                && !val.as_str().is_some_and(crate::http::public_text)
            {
                continue;
            }
            if *key == "stages" {
                let steps = val
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|step| {
                        let stage = step.get("stage")?.as_str()?;
                        let at = step.get("at")?.as_str()?;
                        (crate::http::public_text(stage) && crate::http::public_text(at))
                            .then(|| json!({"stage":stage,"at":at}))
                    })
                    .collect();
                clean.insert("stages".into(), Value::Array(steps));
            } else if *key == "result" {
                if let Some(res) = val.as_object() {
                    let mut clean_res = serde_json::Map::new();
                    for rk in PUBLIC_RUN_RESULT_FIELDS {
                        if let Some(rv) = res.get(*rk) {
                            if *rk == "questions" {
                                let safe = rv
                                    .as_array()
                                    .into_iter()
                                    .flatten()
                                    .filter_map(Value::as_str)
                                    .filter(|q| crate::http::public_text(q))
                                    .collect::<Vec<_>>();
                                clean_res.insert("questions".into(), json!(safe));
                            } else if !rv.is_object()
                                && !rv.is_array()
                                && rv.as_str().is_none_or(crate::http::public_text)
                            {
                                clean_res.insert((*rk).to_string(), rv.clone());
                            }
                        }
                    }
                    clean.insert("result".to_string(), Value::Object(clean_res));
                } else {
                    clean.insert("result".to_string(), Value::Null);
                }
            } else if !val.is_object()
                && !val.is_array()
                && (!matches!(*key, "stage" | "status" | "profile")
                    || val.as_str().is_some_and(crate::http::public_text))
            {
                clean.insert((*key).to_string(), val.clone());
            }
        }
    }
    Value::Object(clean)
}

fn show(run: &Value, format: Format) {
    let run = sanitize_run(run);
    if format == Format::Json {
        print_json(&run);
        return;
    }
    let status = cell(run.get("status"), "");
    let mut view = TableView::properties(format!("Run {}", cell(run.get("id"), "")));
    view.property("Task", cell(run.get("task_name"), ""));
    if let Some(id) = run.get("world_id").and_then(Value::as_str) {
        view.property("World", id);
    }
    view.property("Status", status_label(&status));
    if status == "running" {
        view.property("Stage", stage_label(&cell(run.get("stage"), "")));
    }
    view.property("Progress", bar(percent(&run)));
    if let Some(message) = run.get("message").and_then(Value::as_str) {
        view.property("Message", message);
    }
    view.property(
        "Budget",
        format!(
            "{} GPU-hours",
            number(run.get("max_gpu_hours")).unwrap_or_default()
        ),
    );
    if let Some(profile) = run
        .get("profile")
        .and_then(Value::as_str)
        .filter(|p| *p != "balanced")
    {
        view.property("Profile", profile);
    }
    view.property(
        "Started",
        format!(
            "from the {} by {}",
            if origin(run.get("created_via")) == "Console" {
                "console"
            } else {
                "CLI"
            },
            cell(run.get("created_by"), "")
        ),
    );
    view.property("Created", format_time(&cell(run.get("created_at"), "")));
    for (name, key) in [("Began", "started_at"), ("Ended", "finished_at")] {
        if let Some(at) = run.get(key).and_then(Value::as_str) {
            view.property(name, format_time(at));
        }
    }
    let result = run.get("result").filter(|r| r.is_object());
    if let Some(result) = result {
        match result.get("verdict").and_then(Value::as_str) {
            Some("better") => view.property("Result", "Better than the current method"),
            Some("not_better") => {
                view.property("Result", "Not measurably better than the current method")
            }
            Some("inconclusive") => view.property("Result", "Inconclusive"),
            _ => {}
        }
        for (name, key) in [
            ("Model score", "policy_score"),
            ("Current method score", "baseline_score"),
        ] {
            if let Some(value) = number(result.get(key)) {
                view.property(name, value);
            }
        }
        if let Some(difference) = number(result.get("difference")) {
            view.property(
                "Difference",
                match number(result.get("margin")) {
                    Some(margin) => format!("{difference} ± {margin}"),
                    None => difference,
                },
            );
        }
        if let Some(scenarios) = result.get("scenarios").and_then(Value::as_u64) {
            view.property("Held-out scenarios", scenarios.to_string());
        }
        hours_used(&mut view, result);
    }
    view.print();
    let questions: Vec<&str> = result
        .and_then(|r| r.get("questions"))
        .and_then(Value::as_array)
        .map(|q| q.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if !questions.is_empty() {
        out("\nAdd the answers to the task, then start a new run:");
        for question in questions {
            out(format!("  - {question}"));
        }
    }
}

/// One line that says where a run is.
fn line(run: &Value) -> String {
    let status = cell(run.get("status"), "");
    let label = if status == "running" {
        stage_label(&cell(run.get("stage"), "")).to_string()
    } else {
        status_label(&status).to_string()
    };
    match run.get("message").and_then(Value::as_str) {
        Some(message) if !message.is_empty() => {
            format!("{}  {label}: {message}", bar(percent(run)))
        }
        _ => format!("{}  {label}", bar(percent(run))),
    }
}

fn follow(client: &ApiClient, run_id: &str, interval: u64, format: Format) -> Result<()> {
    let live = io::stderr().is_terminal();
    let wait = Duration::from_secs(interval.clamp(1, 60));
    let mut last = String::new();
    let mut width = 0;
    if live {
        note("Following the run. Ctrl-C stops following; the run goes on.");
    }
    let run = loop {
        let run = client.get_json(&["v1", "runs", run_id], &[])?;
        let now = line(&sanitize_run(&run));
        if now != last {
            if live {
                let pad = width.max(now.chars().count());
                let _ = write!(io::stderr().lock(), "\r{now:<pad$}");
                let _ = io::stderr().flush();
                width = now.chars().count();
            } else {
                note(&now);
            }
            last = now;
        }
        if finished(&run) {
            break run;
        }
        sleep(wait);
    };
    if live {
        note("");
    }
    show(&run, format);
    match run.get("status").and_then(Value::as_str) {
        Some("succeeded") => Ok(()),
        Some("cancelled") => Err(CliError::new("The run was cancelled")),
        _ => Err(CliError::with_details(
            "The run failed",
            cell(run.get("message"), "It did not finish."),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_fills_with_the_percentage() {
        assert_eq!(bar(0), "[------------------------]   0%");
        assert_eq!(bar(50), "[############------------]  50%");
        assert_eq!(bar(100), "[########################] 100%");
        assert_eq!(bar(250), bar(100));
        assert!(bar(4).starts_with("[-"), "under one cell shows none");
    }

    #[test]
    fn a_budget_is_a_plain_number_above_zero() {
        for good in ["0.5", "1", "1000", "0.0001", " 2.25 "] {
            assert_eq!(budget(good).unwrap(), good.trim());
        }
        for bad in [
            "0", "-1", "1e3", "1000.5", "0.00001", "abc", "", "1.", "NaN", "1.2.3",
        ] {
            assert!(budget(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_line_names_the_stage_while_running_and_the_status_after() {
        let running = json!({"status": "running", "stage": "training", "progress": 60, "message": "Training."});
        assert_eq!(line(&running), format!("{}  Training: Training.", bar(60)));
        let done =
            json!({"status": "succeeded", "stage": "done", "progress": 100, "message": null});
        assert_eq!(line(&done), format!("{}  Finished", bar(100)));
        assert!(finished(&done) && !finished(&running));
    }
}
