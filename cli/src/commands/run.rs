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
                return follow(&client, settings, &run_id, interval, format);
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
        RunCommand::Watch { run_id, interval } => {
            follow(&client, settings, &run_id, interval, format)
        }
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
    "metrics",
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

const METRICS_INT_FIELDS: &[&str] = &[
    "iteration",
    "total_iterations",
    "round",
    "total_rounds",
    "episodes",
    "steps",
];

const METRICS_NONNEG_NUM_FIELDS: &[&str] = &[
    "wall_seconds",
    "episodes_per_sec",
    "eta_seconds",
    "gpu_hours_used",
    "cpu_hours_used",
];

const HISTORY_INT_FIELDS: &[&str] = &["step", "round", "episodes"];
const HISTORY_NONNEG_NUM_FIELDS: &[&str] = &["elapsed_seconds", "episodes_per_sec", "margin"];
const HISTORY_NUM_FIELDS: &[&str] = &[
    "policy_score",
    "baseline_score",
    "selection_score",
    "difference",
];

fn is_nonneg_int(val: &Value) -> bool {
    val.as_u64().is_some()
}

fn is_finite_num(val: &Value) -> bool {
    val.is_number() && val.as_f64().is_some_and(f64::is_finite)
}

fn is_nonneg_num(val: &Value) -> bool {
    val.is_number() && val.as_f64().is_some_and(|n| n.is_finite() && n >= 0.0)
}

fn valid_checkpoint_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && crate::http::public_text(name)
}

fn sanitize_metrics(obj: &serde_json::Map<String, Value>) -> Value {
    let mut clean = serde_json::Map::new();
    for key in METRICS_INT_FIELDS {
        if let Some(val) = obj.get(*key).filter(|v| is_nonneg_int(v)) {
            clean.insert((*key).to_string(), val.clone());
        }
    }
    for key in METRICS_NONNEG_NUM_FIELDS {
        if let Some(val) = obj.get(*key).filter(|v| is_nonneg_num(v)) {
            clean.insert((*key).to_string(), val.clone());
        }
    }
    if let Some(best) = obj.get("best") {
        if let Some(bmap) = best.as_object() {
            let mut clean_best = serde_json::Map::new();
            for key in ["round", "step"] {
                if let Some(val) = bmap.get(key).filter(|v| is_nonneg_int(v)) {
                    clean_best.insert(key.to_string(), val.clone());
                }
            }
            for key in ["score", "difference"] {
                if let Some(val) = bmap.get(key).filter(|v| is_finite_num(v)) {
                    clean_best.insert(key.to_string(), val.clone());
                }
            }
            if !clean_best.is_empty() {
                clean.insert("best".to_string(), Value::Object(clean_best));
            }
        } else if best.is_null() {
            clean.insert("best".to_string(), Value::Null);
        }
    }
    if let Some(history) = obj.get("history").and_then(Value::as_array) {
        let points: Vec<Value> = history
            .iter()
            .filter_map(|item| {
                let row = item.as_object()?;
                let mut pt = serde_json::Map::new();
                for key in HISTORY_INT_FIELDS {
                    if let Some(val) = row.get(*key).filter(|v| is_nonneg_int(v)) {
                        pt.insert((*key).to_string(), val.clone());
                    }
                }
                for key in HISTORY_NONNEG_NUM_FIELDS {
                    if let Some(val) = row.get(*key).filter(|v| is_nonneg_num(v)) {
                        pt.insert((*key).to_string(), val.clone());
                    }
                }
                for key in HISTORY_NUM_FIELDS {
                    if let Some(val) = row.get(*key).filter(|v| is_finite_num(v)) {
                        pt.insert((*key).to_string(), val.clone());
                    }
                }
                (!pt.is_empty()).then_some(Value::Object(pt))
            })
            .collect();
        clean.insert("history".to_string(), Value::Array(points));
    }
    if let Some(checkpoints) = obj.get("checkpoints").and_then(Value::as_array) {
        let rows: Vec<Value> = checkpoints
            .iter()
            .filter_map(|item| {
                let row = item.as_object()?;
                let mut ckpt = serde_json::Map::new();
                if let Some(name) = row
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| valid_checkpoint_name(s))
                {
                    ckpt.insert("name".to_string(), json!(name));
                }
                for key in ["round", "step"] {
                    if let Some(val) = row.get(key).filter(|v| is_nonneg_int(v)) {
                        ckpt.insert(key.to_string(), val.clone());
                    }
                }
                for key in ["score", "difference"] {
                    if let Some(val) = row.get(key).filter(|v| is_finite_num(v)) {
                        ckpt.insert(key.to_string(), val.clone());
                    }
                }
                if let Some(best) = row.get("best").and_then(Value::as_bool) {
                    ckpt.insert("best".to_string(), json!(best));
                }
                if let Some(at) = row
                    .get("at")
                    .and_then(Value::as_str)
                    .filter(|s| crate::http::public_text(s))
                {
                    ckpt.insert("at".to_string(), json!(at));
                }
                (!ckpt.is_empty()).then_some(Value::Object(ckpt))
            })
            .collect();
        clean.insert("checkpoints".to_string(), Value::Array(rows));
    }
    if let Some(events) = obj.get("events").and_then(Value::as_array) {
        let rows: Vec<Value> = events
            .iter()
            .filter_map(|item| {
                let row = item.as_object()?;
                let message = row
                    .get("message")
                    .and_then(Value::as_str)
                    .filter(|s| crate::http::public_text(s))?;
                let mut ev = serde_json::Map::new();
                if let Some(at) = row
                    .get("at")
                    .and_then(Value::as_str)
                    .filter(|s| crate::http::public_text(s))
                {
                    ev.insert("at".to_string(), json!(at));
                }
                if let Some(el) = row.get("elapsed_seconds").filter(|v| is_nonneg_num(v)) {
                    ev.insert("elapsed_seconds".to_string(), el.clone());
                }
                if let Some(kind) = row
                    .get("kind")
                    .and_then(Value::as_str)
                    .filter(|k| matches!(*k, "stage" | "eval" | "checkpoint" | "status"))
                {
                    ev.insert("kind".to_string(), json!(kind));
                }
                ev.insert("message".to_string(), json!(message));
                Some(Value::Object(ev))
            })
            .collect();
        clean.insert("events".to_string(), Value::Array(rows));
    }
    Value::Object(clean)
}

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
            } else if *key == "metrics" {
                if let Some(obj) = val.as_object() {
                    clean.insert("metrics".to_string(), sanitize_metrics(obj));
                } else {
                    clean.insert("metrics".to_string(), Value::Null);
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
    let metrics = run.get("metrics").filter(|m| m.is_object());
    if let Some(metrics) = metrics {
        if let Some(iter) = metrics.get("iteration").and_then(Value::as_u64) {
            let mut text = match metrics.get("total_iterations").and_then(Value::as_u64) {
                Some(total) if total > 0 => format!("{iter} / {total}"),
                _ => iter.to_string(),
            };
            if let (Some(round), Some(total_rounds)) = (
                metrics.get("round").and_then(Value::as_u64),
                metrics.get("total_rounds").and_then(Value::as_u64),
            ) {
                if total_rounds > 0 {
                    text.push_str(&format!(" (round {round}/{total_rounds})"));
                }
            }
            view.property("Iterations", text);
        }
        if let Some(episodes) = metrics.get("episodes").and_then(Value::as_u64) {
            view.property("Practice episodes", episodes.to_string());
        }
        if result.is_none() {
            if let Some(best_score) = number(metrics.pointer("/best/score")) {
                let text = match metrics.pointer("/best/difference").and_then(Value::as_f64) {
                    Some(diff) if diff > 0.0 => format!(
                        "{best_score} (+{} vs baseline)",
                        number(Some(&json!(diff))).unwrap_or_default()
                    ),
                    Some(diff) => format!(
                        "{best_score} ({} vs baseline)",
                        number(Some(&json!(diff))).unwrap_or_default()
                    ),
                    None => best_score,
                };
                view.property("Best score", text);
            } else if let Some(latest) =
                metrics
                    .get("history")
                    .and_then(Value::as_array)
                    .and_then(|rows| {
                        rows.iter()
                            .rev()
                            .find_map(|r| number(r.get("policy_score")))
                    })
            {
                view.property("Latest score", latest);
            }
            if let Some(rate) = metrics
                .get("episodes_per_sec")
                .and_then(Value::as_f64)
                .filter(|r| *r > 0.0)
            {
                let rate_text = number(Some(&json!(rate))).unwrap_or_default();
                let text = match metrics
                    .get("eta_seconds")
                    .and_then(Value::as_f64)
                    .filter(|e| *e > 0.0)
                {
                    Some(eta) => format!(
                        "{rate_text} episodes/s (ETA {})",
                        super::model::duration(eta)
                    ),
                    None => format!("{rate_text} episodes/s"),
                };
                view.property("Throughput", text);
            }
            let gpu = metrics.get("gpu_hours_used").and_then(Value::as_f64);
            let cpu = metrics.get("cpu_hours_used").and_then(Value::as_f64);
            if gpu.is_some() || cpu.is_some() {
                let mut hours = serde_json::Map::new();
                if let Some(g) = gpu {
                    hours.insert("gpu_hours".into(), json!(g));
                }
                if let Some(c) = cpu {
                    hours.insert("cpu_hours".into(), json!(c));
                }
                hours_used(&mut view, &Value::Object(hours));
            }
        }
    }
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

fn follow(
    client: &ApiClient,
    settings: &Settings,
    run_id: &str,
    interval: u64,
    format: Format,
) -> Result<()> {
    let wait = Duration::from_secs(interval.clamp(1, 60));
    if io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && io::stderr().is_terminal()
        && format == Format::Table
    {
        match crate::tui::watch_run(settings, run_id, wait)? {
            Some(run) => {
                show(&run, format);
                return finish_status(&run);
            }
            None => {
                note(format!(
                    "Detached from run {run_id}; the run continues on the server."
                ));
                return Ok(());
            }
        }
    }
    let live = io::stderr().is_terminal();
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
    finish_status(&run)
}

fn finish_status(run: &Value) -> Result<()> {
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

    #[test]
    fn sanitize_run_preserves_public_metrics_and_strips_internals() {
        let raw = json!({
            "id": "run-1",
            "status": "running",
            "stage": "training",
            "progress": 75,
            "metrics": {
                "iteration": 48,
                "total_iterations": 64,
                "round": 6,
                "total_rounds": 8,
                "episodes": 76800,
                "steps": 1440,
                "wall_seconds": 312.4,
                "episodes_per_sec": 245.8,
                "eta_seconds": 104.1,
                "gpu_hours_used": 1.38,
                "cpu_hours_used": 0.0,
                "algorithm": "private_algo",
                "best": {"round": 6, "step": 48, "score": -818.4, "difference": 93.6, "optimizer": "adamw"},
                "history": [
                    {
                        "step": 0, "round": 0, "elapsed_seconds": 4.2,
                        "policy_score": -942.0, "baseline_score": -912.0,
                        "selection_score": -948.5, "difference": -30.0, "margin": 29.0,
                        "episodes": 0, "episodes_per_sec": 0.0, "device": "cuda"
                    },
                    {"step": -5, "policy_score": "bad"}
                ],
                "checkpoints": [
                    {"name": "round-0", "round": 0, "step": 0, "score": -942.0, "difference": -30.0, "best": false, "at": "2026-12-16T08:02:04Z", "precision": "bf16"},
                    {"name": "../lanes.so", "round": 1, "step": 8, "score": -900.0, "best": true, "at": "/tmp/private"}
                ],
                "events": [
                    {"at": "2026-12-16T08:02:04Z", "elapsed_seconds": 4.2, "kind": "eval", "message": "Eval round 0: score -942.0 (-30.0 vs baseline)", "extra": "hidden"},
                    {"at": "2026-12-16T08:02:08Z", "elapsed_seconds": 8.0, "kind": "optimizer", "message": "Loaded /tmp/lanes.so with ppo"},
                    {"at": "2026-12-16T08:02:10Z", "elapsed_seconds": 10.0, "kind": "unknown_kind", "message": "Checkpoint saved"}
                ]
            }
        });
        let clean = sanitize_run(&raw);
        let text = clean.to_string();
        for forbidden in [
            "private_algo",
            "adamw",
            "cuda",
            "bf16",
            "lanes.so",
            "ppo",
            "hidden",
            "unknown_kind",
        ] {
            assert!(!text.contains(forbidden), "{forbidden} leaked in {text}");
        }
        let m = &clean["metrics"];
        assert_eq!(m["iteration"], 48);
        assert_eq!(m["episodes"], 76800);
        assert_eq!(
            m["best"],
            json!({"round": 6, "step": 48, "score": -818.4, "difference": 93.6})
        );
        assert_eq!(m["history"].as_array().unwrap().len(), 1);
        assert_eq!(m["checkpoints"][0]["name"], "round-0");
        assert!(m["checkpoints"][1].get("name").is_none());
        assert!(m["checkpoints"][1].get("at").is_none());
        assert_eq!(m["checkpoints"][1]["best"], true);
        assert_eq!(m["events"].as_array().unwrap().len(), 2);
        assert_eq!(m["events"][0]["kind"], "eval");
        assert!(m["events"][1].get("kind").is_none());
        assert_eq!(m["events"][1]["message"], "Checkpoint saved");
    }
}
