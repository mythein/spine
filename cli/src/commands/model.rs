//! `spine model`: the models your runs trained, and asking one for a decision.
//!
//! A run that finishes leaves a model. It is the same model in the web
//! console and here. You see how it was trained and how it did, you can
//! have it served, and a served model answers `spine model decide`.

use std::fs;
use std::io::Read;

use serde_json::{json, Value};

use crate::cli::ModelCommand;
use crate::commands::api_client;
use crate::config::Settings;
use crate::error::{CliError, Result};
use crate::http::{public_content, public_text, ApiClient};
use crate::output::{
    cell, format_size, format_time, note, object_rows, out, print_json, Format, TableView,
};
use crate::prompt::confirm;

pub fn run(command: ModelCommand, format: Format, settings: &Settings) -> Result<()> {
    let client = api_client(settings)?;
    match command {
        ModelCommand::List { served } => list(&client, served, format),
        ModelCommand::Info { model_id } => {
            let model = client.get_json(&["v1", "models", &model_id], &[])?;
            show(&model, format);
            Ok(())
        }
        ModelCommand::Rename { model_id, name } => {
            let body = json!({"name": name});
            let model = client.send_json("PATCH", &["v1", "models", &model_id], Some(&body))?;
            match format {
                Format::Json => print_json(&sanitize_model(&model)),
                Format::Table => out(format!(
                    "Model {model_id} is now named '{}'.",
                    cell(model.get("name"), "")
                )),
            }
            Ok(())
        }
        ModelCommand::Serve {
            model_id,
            latency_tier,
        } => {
            // Without a latency tier (or standard) the request has no body, as before: an older
            // platform accepts it.
            let body = latency_tier
                .filter(|t| t.as_str() != "standard")
                .map(|tier| json!({"latency_tier": tier}));
            let model =
                client.send_json("POST", &["v1", "models", &model_id, "serve"], body.as_ref())?;
            match format {
                Format::Json => print_json(&sanitize_model(&model)),
                Format::Table => out(match serving(&model).as_str() {
                    "on" => format!("Model {model_id} is being served."),
                    _ => {
                        format!("Model {model_id} is starting. See 'spine model info {model_id}'.")
                    }
                }),
            }
            Ok(())
        }
        ModelCommand::Stop { model_id } => {
            let model = client.send_json("POST", &["v1", "models", &model_id, "stop"], None)?;
            match format {
                Format::Json => print_json(&sanitize_model(&model)),
                Format::Table => out(match serving(&model).as_str() {
                    "off" => format!("Model {model_id} is no longer served."),
                    _ => format!("Model {model_id} was asked to stop. It stops soon."),
                }),
            }
            Ok(())
        }
        ModelCommand::Use { model_id } => {
            let model = client.get_json(&["v1", "models", &model_id], &[])?;
            how_to(&sanitize_model(&model), &settings.base_url, format);
            Ok(())
        }
        ModelCommand::Ask { model_id, question } => {
            let body = json!({
                "model": model_id,
                "messages": [{"role": "user", "content": question}],
            });
            if matches!(format, Format::Table) {
                crate::output::note(
                    "Asking the model. An answer in words can take a minute or two.",
                );
            }
            let answer = sanitize_answer(&client.send_json_slow(
                "POST",
                &["v1", "chat", "completions"],
                Some(&body),
            )?);
            match format {
                Format::Json => print_json(&answer),
                Format::Table => {
                    out(cell(
                        answer.pointer("/choices/0/message/content"),
                        "The model gave no answer.",
                    ));
                    if let Some(decision) = answer.get("decision").filter(|d| d.is_object()) {
                        out("");
                        decided(decision, format);
                    }
                }
            }
            Ok(())
        }
        ModelCommand::Decide {
            model_id,
            state,
            taken,
            effort,
        } => {
            let mut body = json!({"state": document(&state, "--state")?});
            if let Some(taken) = taken {
                body["taken"] = document(&taken, "--taken")?;
            }
            if let Some(level) = effort.filter(|e| e.as_str() != "standard") {
                body["effort"] = json!(level);
            }
            let decision =
                client.send_json("POST", &["v1", "models", &model_id, "decide"], Some(&body))?;
            decided(&decision, format);
            Ok(())
        }
        ModelCommand::Outcome {
            decision_id,
            reward,
            outcome,
        } => {
            if reward.is_none() && outcome.is_none() {
                return Err(CliError::new(
                    "Give the reward (--reward), what happened (--outcome) or both.",
                ));
            }
            let mut body = json!({"decision_id": decision_id});
            if let Some(reward) = reward {
                if !reward.is_finite() {
                    return Err(CliError::new("--reward is a finite number."));
                }
                body["reward"] = json!(reward);
            }
            if let Some(outcome) = outcome {
                body["outcome"] = document(&outcome, "--outcome")?;
            }
            let recorded = client.send_json("POST", &["v1", "outcomes"], Some(&body))?;
            if format == Format::Json {
                print_json(&recorded);
            } else {
                out(format!("Recorded the outcome of decision {decision_id}."));
            }
            Ok(())
        }
        ModelCommand::Delete { model_id, yes } => {
            if !yes && !confirm(&format!("Delete model {model_id} permanently?")) {
                note("Nothing was deleted.");
                return Ok(());
            }
            client.send("DELETE", &["v1", "models", &model_id], None)?;
            out(format!("Deleted model {model_id}."));
            Ok(())
        }
    }
}

/// A JSON document given inline, as `@file`, or as `-` for standard input.
fn document(raw: &str, option: &str) -> Result<Value> {
    let text = if raw == "-" {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text).map_err(|e| {
            CliError::with_details("Standard input could not be read", e.to_string())
        })?;
        text
    } else if let Some(path) = raw.strip_prefix('@') {
        fs::read_to_string(path).map_err(|e| {
            CliError::with_details(format!("{path} could not be read"), e.to_string())
        })?
    } else {
        raw.to_string()
    };
    serde_json::from_str(&text).map_err(|e| {
        CliError::with_details(
            format!("{option} is not JSON"),
            format!("{e}. Give JSON, @FILE with JSON in it, or - to read it from standard input."),
        )
    })
}

pub(crate) fn serving(model: &Value) -> String {
    cell(model.get("serving").and_then(|s| s.get("status")), "off")
}

fn serving_label(status: &str) -> &str {
    match status {
        "off" => "Not served",
        "starting" => "Starting",
        "on" => "Served",
        "stopping" => "Stopping",
        other => other,
    }
}

fn verdict_label(verdict: &str) -> &str {
    match verdict {
        "better" => "Better than the current method",
        "not_better" => "Not measurably better than the current method",
        "inconclusive" => "Inconclusive",
        other => other,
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

/// `1 h 2 min 5 s`, from seconds.
pub fn duration(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let (hours, minutes, rest) = (total / 3600, (total % 3600) / 60, total % 60);
    match (hours, minutes) {
        (0, 0) => format!("{rest} s"),
        (0, _) => format!("{minutes} min {rest} s"),
        _ => format!("{hours} h {minutes} min {rest} s"),
    }
}

/// The requests a served model answers, written out for this model and this API.
fn how_to(model: &Value, base_url: &str, format: Format) {
    let id = cell(model.get("id"), "");
    let base = base_url.trim_end_matches('/');
    let chat = model
        .pointer("/serving/chat")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let status = serving(model);
    if format == Format::Json {
        print_json(&json!({
            "model": id,
            "serving": status,
            "chat": chat,
            "decide": {
                "method": "POST",
                "url": format!("{base}/v1/models/{id}/decide"),
                "body": {"state": {}},
            },
            "openai_compatible": {"base_url": format!("{base}/v1"), "model": id},
        }));
        return;
    }
    if status != "on" {
        out(format!(
            "Model {id} is not served now. Turn serving on with 'spine model serve {id}'; these requests answer once it is on.\n"
        ));
    }
    out("A decision for a state (for software):\n");
    out(format!("  spine model decide {id} --state @state.json\n"));
    out(format!("  curl {base}/v1/models/{id}/decide \\"));
    out("    -H \"Authorization: Bearer $SPINE_API_KEY\" \\");
    out("    -H \"Content-Type: application/json\" \\");
    out("    -d '{\"state\": {...}}'");
    out("\nThe state is JSON in the form 'spine model info' shows for this model.");
    out("\nA question in words (OpenAI-compatible, for people and chat tools):\n");
    out(format!("  spine model ask {id} \"<your question>\"\n"));
    out("  from openai import OpenAI");
    out(format!(
        "  client = OpenAI(base_url=\"{base}/v1\", api_key=\"<your Spine API key>\")"
    ));
    out("  answer = client.chat.completions.create(");
    out(format!("      model=\"{id}\","));
    out("      messages=[{\"role\": \"user\", \"content\": \"<your question>\"}],");
    out("  )");
    out("  print(answer.choices[0].message.content)");
    if status == "on" && !chat {
        out("\nThis model answers decisions now; questions in words are not on for it.");
    }
    out("\nBoth use your Spine API key. A key of another organization gets 'not found'.");
}

fn list(client: &ApiClient, only_served: bool, format: Format) -> Result<()> {
    let raw = client.get_json(&["v1", "models"], &[])?;
    let mut response = metadata(&raw, &["object", "serving_open"]);
    let models = object_rows(raw.get("models"), "the model list")?;
    response["models"] = Value::Array(
        models
            .into_iter()
            .map(|m| sanitize_model(&Value::Object(m)))
            .collect(),
    );
    if let Some(data) = raw.get("data").and_then(Value::as_array) {
        response["data"] = Value::Array(
            data.iter()
                .map(|m| metadata(m, &["id", "object", "created", "owned_by"]))
                .collect(),
        );
    }
    if only_served {
        if let Some(models) = response.get_mut("models").and_then(Value::as_array_mut) {
            models.retain(|m| {
                matches!(
                    m.pointer("/serving/status").and_then(Value::as_str),
                    Some("on" | "starting" | "stopping")
                )
            });
        }
    }
    let rows = object_rows(response.get("models"), "the model list")?;
    if format == Format::Json {
        print_json(&response);
        return Ok(());
    }
    let mut view = TableView::new(&[
        "Model ID",
        "Name",
        "Result",
        "Trained in",
        "Serving",
        "Created",
    ])
    .titled(match (rows.len(), only_served) {
        (0, true) => {
            "No model is served now. Turn one on with 'spine model serve MODEL_ID'".to_string()
        }
        (0, false) => "No models yet. A run that finishes leaves one.".to_string(),
        (count, true) => format!("{count} model(s) served"),
        (count, false) => format!("{count} model(s)"),
    });
    for row in &rows {
        let row = Value::Object(row.clone());
        let training = row.get("training");
        let evaluation = row.get("evaluation");
        view.row([
            cell(row.get("id"), ""),
            cell(row.get("name"), ""),
            match cell(evaluation.and_then(|e| e.get("verdict")), "").as_str() {
                "better" => "Better".to_string(),
                "not_better" => "Not better".to_string(),
                "inconclusive" => "Inconclusive".to_string(),
                other => other.to_string(),
            },
            training
                .and_then(|t| t.get("seconds"))
                .and_then(Value::as_f64)
                .map(duration)
                .unwrap_or_default(),
            serving_label(&serving(&row)).to_string(),
            format_time(&cell(row.get("created_at"), "")),
        ]);
    }
    view.print();
    Ok(())
}

const PUBLIC_SERVING_FIELDS: &[&str] = &[
    "status",
    "since",
    "decisions",
    "last_decision_at",
    "chat",
    "latency_tier",
];

fn metadata(raw: &Value, keys: &[&str]) -> Value {
    let mut clean = json!({});
    for &key in keys {
        if let Some(v) = raw.get(key) {
            if !v.is_array() && !v.is_object() && v.as_str().is_none_or(public_text) {
                clean[key] = v.clone();
            }
        }
    }
    clean
}

fn safe_schema(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields
            .iter()
            .all(|(k, v)| public_content(k) && safe_schema(v)),
        Value::Array(items) => items.iter().all(safe_schema),
        Value::String(text) => public_content(text),
        _ => true,
    }
}

fn sanitize_model(model: &Value) -> Value {
    let mut clean = metadata(
        model,
        &["id", "run_id", "size_bytes", "created_by", "created_at"],
    );
    for key in ["name", "task_name"] {
        if let Some(name) = model.get(key).and_then(Value::as_str) {
            clean[key] = json!(name);
        }
    }
    for (key, fields) in [
        ("serving", PUBLIC_SERVING_FIELDS),
        (
            "training",
            &[
                "seconds",
                "practice_episodes",
                "steps",
                "gpu_hours",
                "cpu_hours",
            ],
        ),
        (
            "evaluation",
            &[
                "verdict",
                "policy_score",
                "baseline_score",
                "difference",
                "margin",
                "scenarios",
            ],
        ),
    ] {
        if let Some(v) = model.get(key) {
            clean[key] = metadata(v, fields);
        }
    }
    for key in ["input_schema", "output_schema"] {
        if let Some(v) = model.get(key) {
            clean[key] = if v.is_object() && safe_schema(v) {
                v.clone()
            } else {
                Value::Null
            };
        }
    }
    clean
}

fn sanitize_answer(raw: &Value) -> Value {
    let mut answer = metadata(raw, &["id", "object", "created", "model"]);
    if let Some(d) = raw.get("decision") {
        answer["decision"] = if d.is_object() {
            sanitize_decision(d)
        } else {
            Value::Null
        };
    }
    let mut choices = Vec::new();
    for row in raw
        .get("choices")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let mut choice = metadata(row, &["index", "finish_reason"]);
        let content = row
            .pointer("/message/content")
            .and_then(Value::as_str)
            .filter(|s| public_content(s))
            .unwrap_or("The model gave no answer.");
        choice["message"] = json!({"role": "assistant", "content":content});
        choices.push(choice);
    }
    answer["choices"] = Value::Array(choices);
    answer
}

fn show(model: &Value, format: Format) {
    let model = sanitize_model(model);
    if format == Format::Json {
        print_json(&model);
        return;
    }
    let mut view = TableView::properties(format!("Model {}", cell(model.get("id"), "")));
    view.property("Name", cell(model.get("name"), ""));
    view.property("Task", cell(model.get("task_name"), ""));
    if let Some(run) = model.get("run_id").and_then(Value::as_str) {
        view.property("Run", run);
    }
    view.property("Created", format_time(&cell(model.get("created_at"), "")));
    if let Some(size) = model.get("size_bytes").and_then(Value::as_u64) {
        view.property("Size", format_size(size));
    }
    let training = model.get("training");
    if let Some(seconds) = training
        .and_then(|t| t.get("seconds"))
        .and_then(Value::as_f64)
    {
        view.property("Trained in", duration(seconds));
    }
    if let Some(training) = training {
        super::run::hours_used(&mut view, training);
    }
    for (name, key) in [
        ("Practice episodes", "practice_episodes"),
        ("Training steps", "steps"),
    ] {
        if let Some(count) = training.and_then(|t| t.get(key)).and_then(Value::as_u64) {
            view.property(name, count.to_string());
        }
    }
    let evaluation = model.get("evaluation");
    let verdict = cell(evaluation.and_then(|e| e.get("verdict")), "");
    if !verdict.is_empty() {
        view.property("Result", verdict_label(&verdict));
    }
    for (name, key) in [
        ("Model score", "policy_score"),
        ("Current method score", "baseline_score"),
    ] {
        if let Some(value) = number(evaluation.and_then(|e| e.get(key))) {
            view.property(name, value);
        }
    }
    if let Some(difference) = number(evaluation.and_then(|e| e.get("difference"))) {
        view.property(
            "Difference",
            match number(evaluation.and_then(|e| e.get("margin"))) {
                Some(margin) => format!("{difference} ± {margin}"),
                None => difference,
            },
        );
    }
    if let Some(scenarios) = evaluation
        .and_then(|e| e.get("scenarios"))
        .and_then(Value::as_u64)
    {
        view.property("Held-out scenarios", scenarios.to_string());
    }
    let status = serving(&model);
    view.property("Serving", serving_label(&status));
    let served = model.get("serving");
    if status != "off" {
        if let Some(tier) = served
            .and_then(|s| s.get("latency_tier"))
            .and_then(Value::as_str)
            .filter(|t| *t != "standard")
        {
            view.property("Latency tier", tier);
        }
    }
    if let Some(since) = served.and_then(|s| s.get("since")).and_then(Value::as_str) {
        view.property("Served since", format_time(since));
    }
    if let Some(count) = served
        .and_then(|s| s.get("decisions"))
        .and_then(Value::as_u64)
    {
        view.property("Decisions made", count.to_string());
    }
    if status == "on" {
        let chat = served
            .and_then(|s| s.get("chat"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        view.property("Questions in words", if chat { "Yes" } else { "No" });
    }
    view.print();
    out(format!(
        "\nHow to call it from your own code: 'spine model use {}'",
        cell(model.get("id"), "")
    ));
    for (title, key) in [
        ("A state has this form:", "input_schema"),
        ("A decision has this form:", "output_schema"),
    ] {
        if let Some(schema) = model.get(key).filter(|s| s.is_object()) {
            out(format!("\n{title}"));
            out(serde_json::to_string_pretty(schema).unwrap_or_default());
        }
    }
}

const PUBLIC_DECISION_FIELDS: &[&str] = &[
    "model",
    "decision_id",
    "action",
    "confidence",
    "alternatives",
    "policy_top",
    "value",
    "agrees_with_taken",
    "latency_ms",
];

fn sanitize_candidates(items: &Value) -> Value {
    let Some(list) = items.as_array() else {
        return Value::Null;
    };
    let mut out = Vec::with_capacity(list.len());
    for entry in list {
        let Some(action) = entry.get("action") else {
            continue;
        };
        let mut clean = json!({"action": action});
        for key in ["probability", "prob"] {
            if let Some(v) = entry.get(key).filter(|v| v.is_number() || v.is_null()) {
                clean[key] = v.clone();
            }
        }
        out.push(clean);
    }
    Value::Array(out)
}

fn sanitize_decision(decision: &Value) -> Value {
    let Some(map) = decision.as_object() else {
        return Value::Null;
    };
    let mut clean = serde_json::Map::new();
    for &key in PUBLIC_DECISION_FIELDS {
        if let Some(val) = map.get(key) {
            // Action values belong to the caller's schema. Metadata is typed.
            let value = match key {
                "alternatives" | "policy_top" => sanitize_candidates(val),
                "action" => val.clone(),
                _ if val.is_null() => Value::Null,
                "decision_id" | "model" => {
                    if !val.as_str().is_some_and(public_text) {
                        continue;
                    }
                    val.clone()
                }
                "agrees_with_taken" if val.is_boolean() => val.clone(),
                "confidence" | "value" | "latency_ms" if val.is_number() => val.clone(),
                _ => continue,
            };
            clean.insert(key.to_string(), value);
        }
    }
    Value::Object(clean)
}

fn decided(decision: &Value, format: Format) {
    let decision = sanitize_decision(decision);
    if format == Format::Json {
        print_json(&decision);
        return;
    }
    let compact = |v: Option<&Value>| v.map(Value::to_string).unwrap_or_default();
    let mut view = TableView::properties("Decision");
    view.property("Action", compact(decision.get("action")));
    if let Some(confidence) = decision.get("confidence").and_then(Value::as_f64) {
        view.property("Confidence", format!("{:.0}%", confidence * 100.0));
    }
    if let Some(value) = number(decision.get("value")) {
        view.property("Expected outcome", value);
    }
    if let Some(agrees) = decision.get("agrees_with_taken").and_then(Value::as_bool) {
        view.property("Same as what was done", if agrees { "Yes" } else { "No" });
    }
    if let Some(ms) = decision.get("latency_ms").and_then(Value::as_f64) {
        view.property("Latency", format!("{ms:.1} ms"));
    }
    if let Some(id) = decision.get("decision_id").and_then(Value::as_str) {
        view.property("Decision id", id);
    }
    view.print();
    let alternatives: Vec<&Value> = decision
        .get("alternatives")
        .and_then(Value::as_array)
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    if alternatives.len() > 1 {
        let mut others = TableView::new(&["Action", "Share"]).titled("What it weighed");
        for one in alternatives {
            others.row([
                compact(one.get("action")),
                one.get("probability")
                    .and_then(Value::as_f64)
                    .map(|p| format!("{:.0}%", p * 100.0))
                    .unwrap_or_default(),
            ]);
        }
        others.print();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_answer_keeps_the_decision_and_fraction_but_skips_private_fields() {
        let answer = sanitize_answer(&json!({
            "optimizer": "hidden", "decision": {"action": 3, "device": "hidden"},
            "choices": [
                {"message": {"content":"Order 2/3.", "debug":"hidden"}},
                {"message": {"content":"Open /tmp/hidden"}},
                {"message": {"content":"See `/private/cache/hidden`"}},
                {"message": {"content":"Failed [../session/hidden]"}}
            ]
        }));
        assert_eq!(answer["decision"]["action"], 3);
        assert_eq!(answer["choices"][0]["message"]["content"], "Order 2/3.");
        assert!(!answer.to_string().contains("hidden"));
    }

    #[test]
    fn review_malformed_decision_metadata_cannot_carry_diagnostics() {
        let clean = sanitize_decision(&json!({
            "model": "/private/hidden", "action": {"count": 2}, "confidence": {"device": "hidden"},
            "alternatives": {"device":"hidden"}, "value": -0.4, "policy_top": [
                {"action": {"count": 3}, "probability": {"optimizer":"hidden"}},
                "hidden", {"action":4, "prob":0.2}
            ]
        }));
        assert_eq!(clean["action"]["count"], 2);
        assert_eq!(clean["value"], -0.4);
        assert_eq!(clean["policy_top"][0]["action"]["count"], 3);
        assert_eq!(clean["policy_top"][1]["prob"], 0.2);
        assert!(!clean.to_string().contains("hidden"));
    }

    #[test]
    fn durations_read_as_a_person_would_say_them() {
        assert_eq!(duration(0.4), "0 s");
        assert_eq!(duration(42.5), "43 s");
        assert_eq!(duration(125.0), "2 min 5 s");
        assert_eq!(duration(3725.0), "1 h 2 min 5 s");
    }

    #[test]
    fn a_document_is_json_inline_or_from_a_file() {
        assert_eq!(
            document("{\"stock\": 4}", "--state").unwrap(),
            json!({"stock": 4})
        );
        let refused = document("stock=4", "--state").unwrap_err();
        assert!(refused.to_string().contains("--state is not JSON"));
        assert!(document("@/nonexistent/state.json", "--state").is_err());
    }
}
