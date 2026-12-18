//! Shared public formatting and sanitization helpers kept after removing the
//! legacy `task`, `run`, and `model` CLI commands.

use serde_json::{json, Map, Value};

use crate::http::public_text;

const PUBLIC_RUN_FIELDS: &[&str] = &[
    "id",
    "task_id",
    "task_name",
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
    "parent_run_id",
    "trigger",
    "trigger_note",
    "trigger_meta",
    "evaluation_score",
    "beats_champion",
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

pub(crate) fn percent(run: &Value) -> u64 {
    run.get("progress")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(100)
}

pub(crate) fn finished(run: &Value) -> bool {
    matches!(
        run.get("status").and_then(Value::as_str),
        Some("succeeded" | "failed" | "cancelled")
    )
}

fn is_finite_num(val: &Value) -> bool {
    val.is_number() && val.as_f64().is_some_and(f64::is_finite)
}

/// Strip internal/unknown fields from a run payload (used only when `/watch`
/// follows an older run ID on 404 from the experiences endpoint).
pub(crate) fn sanitize_run(run: &Value) -> Value {
    let Some(map) = run.as_object() else {
        return json!({});
    };
    let mut clean = Map::new();
    for key in PUBLIC_RUN_FIELDS {
        let Some(val) = map.get(*key) else {
            continue;
        };
        if *key == "message" && !val.is_null() && !val.as_str().is_some_and(public_text) {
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
                    (public_text(stage) && public_text(at)).then(|| json!({"stage":stage,"at":at}))
                })
                .collect();
            clean.insert("stages".into(), Value::Array(steps));
        } else if *key == "result" {
            if let Some(res) = val.as_object() {
                let mut clean_res = Map::new();
                for rk in PUBLIC_RUN_RESULT_FIELDS {
                    if let Some(rv) = res.get(*rk) {
                        if *rk == "questions" {
                            let safe = rv
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(Value::as_str)
                                .filter(|q| public_text(q))
                                .collect::<Vec<_>>();
                            clean_res.insert("questions".into(), json!(safe));
                        } else if !rv.is_object()
                            && !rv.is_array()
                            && rv.as_str().is_none_or(public_text)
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
            // Raw metrics (curves/checkpoints/throughput) are intentionally omitted.
            continue;
        } else if *key == "trigger_meta" {
            if val.is_object() || val.is_null() {
                clean.insert("trigger_meta".to_string(), val.clone());
            }
        } else if *key == "trigger" {
            if val.as_str().is_some_and(|t| {
                matches!(t, "manual" | "evolve" | "outcomes" | "schedule" | "update")
            }) {
                clean.insert("trigger".to_string(), val.clone());
            }
        } else if *key == "evaluation_score" {
            if is_finite_num(val) || val.is_null() {
                clean.insert("evaluation_score".to_string(), val.clone());
            }
        } else if *key == "beats_champion" {
            if val.is_boolean() || val.is_null() {
                clean.insert("beats_champion".to_string(), val.clone());
            }
        } else if !val.is_object()
            && !val.is_array()
            && (!matches!(*key, "stage" | "status" | "profile")
                || val.as_str().is_some_and(public_text))
        {
            clean.insert((*key).to_string(), val.clone());
        }
    }
    Value::Object(clean)
}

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

pub(crate) fn sanitize_decision(decision: &Value) -> Value {
    let Some(map) = decision.as_object() else {
        return Value::Null;
    };
    let mut clean = Map::new();
    for &key in PUBLIC_DECISION_FIELDS {
        if let Some(val) = map.get(key) {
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

fn copy_metadata(raw: &Value, fields: &[&str]) -> Value {
    let mut clean = Map::new();
    let Some(map) = raw.as_object() else {
        return Value::Object(clean);
    };
    for &key in fields {
        let Some(val) = map.get(key) else {
            continue;
        };
        if val.is_null()
            || val.is_boolean()
            || val.is_number()
            || val.as_str().is_some_and(public_text)
        {
            clean.insert(key.to_string(), val.clone());
        }
    }
    Value::Object(clean)
}

pub(crate) fn sanitize_answer(raw: &Value) -> Value {
    let mut answer = copy_metadata(raw, &["id", "object", "created", "model"]);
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
        let mut choice = copy_metadata(row, &["index", "finish_reason"]);
        let content = row
            .pointer("/message/content")
            .and_then(Value::as_str)
            .filter(|s| crate::opaque::is_safe_public_text(s, 4000, true))
            .unwrap_or("The experience gave no answer.");
        choice["message"] = json!({"role": "assistant", "content": content});
        choices.push(choice);
    }
    answer["choices"] = Value::Array(choices);
    answer
}
