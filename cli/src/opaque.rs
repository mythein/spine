//! Client-side zero-leak boundary, opaque response allowlists, and stateful `decide`
//! input validation shared by CLI commands, `spine mcp`, and the TUI.
//!
//! Mirrors backend `mythein/opaque.py` as defense-in-depth: structural allowlists are
//! layer 1 and NFKC-normalized denylist/template fallbacks are layer 2. User-authored
//! text (`project.name`, `project.summary`, `project.context`, `experience.name`,
//! `update.message`, and user activity entries) is preserved untouched.

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::error::{CliError, Result};

pub(crate) const PUBLIC_STAGES: &[&str] = &[
    "idle",
    "setting_up",
    "training",
    "updating",
    "ready",
    "needs_input",
    "paused",
    "archived",
    "error",
];

pub(crate) const UPDATE_KINDS: &[&str] = &[
    "progress",
    "blocker",
    "goal_change",
    "answer",
    "feedback",
    "data",
];

pub(crate) const STORED_UPDATE_KINDS: &[&str] = &[
    "onboarding",
    "progress",
    "blocker",
    "goal_change",
    "answer",
    "feedback",
    "data",
];

pub(crate) const EXPERIENCE_ACTIONS: &[&str] = &[
    "pause",
    "resume",
    "archive",
    "unarchive",
    "serve",
    "stop_serving",
];

pub(crate) const DEFAULT_CLARIFYING_QUESTION: &str =
    "What outcome should count as a better result here?";
pub(crate) const DEFAULT_ASK_FALLBACK: &str = "The experience gave no answer.";

const FEEDBACK_KEYS: &[&str] = &[
    "prev_reward",
    "prev_trial_done",
    "trial_idx",
    "trial_tick",
    "prev_action",
];

/// Maximum local file upload size accepted by CLI and `spine mcp` (5 GiB, matching backend).
pub(crate) const MCP_MAX_LOCAL_FILE_BYTES: u64 = 5 * 1024 * 1024 * 1024;
/// Maximum number of local files accepted in a single create/update call (matching backend).
pub(crate) const MAX_EXPERIENCE_FILES: usize = 200;
/// Maximum size of a single inline file (256 KiB, matching backend `MAX_INLINE_FILE_BYTES`).
pub(crate) const MAX_INLINE_FILE_BYTES: usize = 256 * 1024;
/// Maximum number of inline files per request (matching backend `MAX_INLINE_FILES`).
pub(crate) const MAX_INLINE_FILES: usize = 5;

const FORBIDDEN_PHRASES: &[&str] = &[
    "experience.cpp",
    "lanes.so",
    "lane.so",
    "review.json",
    "lane_dir",
    "v_trace",
    "all_reduce",
    "allreduce",
    "lane_module",
    "run.yaml",
    "experience.so",
    "spatial.so",
    "spine_engine",
    "gpu_vectorized",
    "cpu_vectorized",
    "max_policy_lag",
    "snapshot_every",
    "promote_score",
    "demote_score",
    "revisit_every",
    "model_rollouts",
    "replay_batches",
    "multi_agent",
    "world_model",
    "world_revision",
    "world_policy",
    "reviewed_lanes",
    "source_sha256",
    "module_sha256",
    "world_mode",
    "policy_network",
    "experience_runtime",
    "entity_transformer",
    "neural_net",
    "neural_network",
    "neural_networks",
    "actor_critic",
    "on_policy_ac",
    "lpg_disco",
    "meta_rl",
    "meta_trials",
    "ada_rl",
    "comm_vocab",
    "league_kl",
    "self_play",
    "schema_map",
    "spine_coord",
    "bundle_version",
    "red_team",
    "red_teaming",
    "learning_rate",
    "hidden_size",
    "d_model",
    "num_heads",
    "stack_trace",
    "reinforcement_learning",
    "serving_node",
    "serving_nodes",
    "resolved_capabilities",
    "project_memory",
    "task_memory",
    "sibling_experiences",
    "resume_snapshot",
    "resume_layout_hash",
    "layout_hash",
    "replaces_model_id",
    "engine_model",
    "endpoint_url",
    "endpoint_token",
    "mythein_agent",
    "training_spine_engine",
];

const FORBIDDEN_WORDS: &[&str] = &[
    "device",
    "devices",
    "algorithm",
    "algorithms",
    "optimizer",
    "optimizers",
    "optimiser",
    "optimisers",
    "grader",
    "simulator",
    "harness",
    "rollout",
    "rollouts",
    "precision",
    "cuda",
    "nvcc",
    "nccl",
    "nvfp4",
    "bf16",
    "fp32",
    "fp64",
    "ppo",
    "vtrace",
    "mcts",
    "adam",
    "adamw",
    "muon",
    "transformer",
    "gru",
    "mlp",
    "lstm",
    "muzero",
    "lpg",
    "discorl",
    "disco",
    "rl2",
    "sfl",
    "psro",
    "pfsp",
    "physics2d",
    "safetensors",
    "sprt",
    "dlopen",
    "bundle",
    "bundles",
    "checkpoint",
    "checkpoints",
    "verifier",
    "verifiers",
    "hyperparameter",
    "hyperparameters",
    "weights",
    "logit",
    "logits",
    "gradient",
    "gradients",
    "traceback",
    "exception",
    "exceptions",
    "worker",
    "workers",
    "capabilities",
    "postgres",
    "postgresql",
    "alembic",
    "fastapi",
    "uvicorn",
    "pydantic",
    "sqlalchemy",
];

const FORBIDDEN_ERROR_WORDS: &[&str] = &[
    "valueerror",
    "typeerror",
    "keyerror",
    "indexerror",
    "attributeerror",
    "runtimeerror",
    "assertionerror",
    "memoryerror",
    "systemerror",
    "importerror",
    "syntaxerror",
    "connectionerror",
    "timeouterror",
    "oserror",
    "ioerror",
];

const FORBIDDEN_EXTENSIONS: &[&str] = &[
    ".py",
    ".cpp",
    ".hpp",
    ".cu",
    ".cuh",
    ".so",
    ".rs",
    ".json",
    ".yaml",
    ".yml",
    ".toml",
    ".sql",
    ".safetensors",
];

/// What Spine answers when a use case does not belong in it, in the person's language.
pub(crate) const UNSUPPORTED: [&str; 2] = [
    "This use case is not suitable for modeling with Spine and is not supported.",
    "Bu kullanım senaryosu Spine ile modellemeye uygun değil ve desteklenmiyor.",
];

/// Whether `text` is that answer.
pub(crate) fn is_unsupported(text: &str) -> bool {
    UNSUPPORTED.contains(&text.trim())
}

/// True if `text` contains any local path, URL, code extension, IPv4, or internal runtime/RL term.
pub(crate) fn contains_forbidden(text: &str) -> bool {
    let normalized = icu_normalizer::ComposingNormalizer::new_nfkc().normalize(text);
    let lower = normalized.to_lowercase();

    if lower.contains('\\')
        || lower.contains("file://")
        || lower.contains("http://")
        || lower.contains("https://")
        || lower.contains("std::")
        || lower.contains("rl²")
    {
        return true;
    }

    // Bare tilde or local path prefixes (preserving fractions like "2/3").
    if lower
        .split(|c: char| c.is_whitespace() || ":='\"(`[{<>,|*“‘".contains(c))
        .any(|word| {
            word == "~"
                || word.starts_with('/')
                || word.starts_with("~/")
                || word.starts_with("../")
                || word.starts_with("./")
        })
    {
        return true;
    }

    // localhost:<port> or IPv4 addresses.
    if has_localhost_port(&lower) || has_ipv4(&lower) {
        return true;
    }

    // Code / artifact file extensions.
    if has_forbidden_extension(&lower) {
        return true;
    }

    // Multi-word internal phrases (normalized across `-` and spaces) on non-alphanumeric boundaries
    // so e.g. "improved model" (`improved_model`) does not falsely match `d_model`.
    let underscored = lower.replace(['-', ' '], "_");
    if FORBIDDEN_PHRASES
        .iter()
        .any(|p| contains_bounded_phrase(&underscored, p))
    {
        return true;
    }

    // Single-word internal tokens + `abi_<digits>` / `abi<digits>` + `Exception` suffixes.
    for word in lower.split(|c: char| !c.is_ascii_alphanumeric()) {
        if word.is_empty() {
            continue;
        }
        if FORBIDDEN_WORDS.contains(&word) || FORBIDDEN_ERROR_WORDS.contains(&word) {
            return true;
        }
        if word.ends_with("exception") || word.ends_with("exceptions") {
            return true;
        }
        if let Some(rest) = word.strip_prefix("abi") {
            if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    lower
        .replace('-', "_")
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|tok| {
            tok.strip_prefix("abi_")
                .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
        })
}

fn contains_bounded_phrase(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let mut offset = 0;
    while let Some(pos) = haystack[offset..].find(needle) {
        let start = offset + pos;
        let end = start + needle.len();
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        offset = start + 1;
    }
    false
}

fn has_localhost_port(lower: &str) -> bool {
    let mut rest = lower;
    while let Some(idx) = rest.find("localhost:") {
        let after = &rest[idx + "localhost:".len()..];
        if after.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
            return true;
        }
        rest = after;
    }
    false
}

fn has_ipv4(lower: &str) -> bool {
    lower
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .any(|part| {
            let mut segs = part.split('.');
            let Some(a) = segs.next() else { return false };
            let Some(b) = segs.next() else { return false };
            let Some(c) = segs.next() else { return false };
            let Some(d) = segs.next() else { return false };
            segs.next().is_none()
                && [a, b, c, d]
                    .iter()
                    .all(|s| (1..=3).contains(&s.len()) && s.bytes().all(|x| x.is_ascii_digit()))
        })
}

fn has_forbidden_extension(lower: &str) -> bool {
    for ext in FORBIDDEN_EXTENSIONS {
        let mut rest = lower;
        while let Some(idx) = rest.find(ext) {
            let after = &rest[idx + ext.len()..];
            let next_is_alnum = after
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric());
            if !next_is_alnum {
                return true;
            }
            rest = after;
        }
    }
    false
}

/// Strict predicate for agent- or system-authored prose shown on public Experience surfaces.
pub(crate) fn is_safe_public_text(text: &str, limit: usize, allow_newlines: bool) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || text.chars().count() > limit {
        return false;
    }
    let normalized = icu_normalizer::ComposingNormalizer::new_nfkc().normalize(text);
    if contains_forbidden(&normalized) {
        return false;
    }
    for ch in normalized.chars() {
        if ch == '\\' {
            return false;
        }
        if !allow_newlines && matches!(ch, '\r' | '\n' | '\t') {
            return false;
        }
        if ch.is_control() && !(allow_newlines && ch == '\n') {
            return false;
        }
    }
    true
}

pub(crate) fn sanitize_text(
    raw: Option<&str>,
    fallback: &str,
    limit: usize,
    allow_newlines: bool,
) -> String {
    if let Some(value) = raw {
        let normalized_nl = value.replace("\r\n", "\n");
        let candidate = if allow_newlines {
            normalized_nl.trim().to_string()
        } else {
            normalized_nl
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        };
        if is_safe_public_text(&candidate, limit, allow_newlines) {
            return candidate;
        }
    }
    fallback.to_string()
}

pub(crate) fn stage_label(stage: &str) -> &'static str {
    match stage {
        "idle" => "Idle",
        "setting_up" => "Setting up",
        "training" => "Learning",
        "updating" => "Updating",
        "ready" => "Ready",
        "needs_input" => "Needs input",
        "paused" => "Paused",
        "archived" => "Archived",
        "error" => "Error",
        _ => "Unknown",
    }
}

pub(crate) fn default_summary_for_stage(stage: &str) -> &'static str {
    match stage {
        "idle" => "Created and waiting to start.",
        "setting_up" => "Preparing your experience from the brief and files.",
        "updating" => "Reviewing your latest updates and adjusting the experience.",
        "training" => "Learning in progress.",
        "ready" => "Ready.",
        "needs_input" => "Spine needs a quick clarification before continuing.",
        "paused" => "Paused. Send resume to continue.",
        "archived" => "Archived.",
        "error" => "Learning stopped unexpectedly. Send an update or resume to retry.",
        _ => "Updating experience status.",
    }
}

pub(crate) fn safe_schema(value: &Value) -> bool {
    match value {
        Value::Object(map) => map
            .iter()
            .all(|(k, v)| !contains_forbidden(k) && safe_schema(v)),
        Value::Array(items) => items.iter().all(safe_schema),
        Value::String(s) => !contains_forbidden(s),
        _ => true,
    }
}

/// Returns a Spine code name (`M-v13-moonwalk-exp-midi-tr-3fa9c2`) only when it matches
/// `^M-v\d{1,3}-[a-z]{3,12}-(exp|mod)-(mini|midi|maxi)-(tr|en)-[0-9a-f]{6}$`; anything else
/// is treated as absent.
pub(crate) fn clean_code_name(raw: Option<&Value>) -> Option<String> {
    let text = raw?.as_str()?;
    let mut parts = text.split('-');
    let ok = parts.next() == Some("M")
        && parts.next().is_some_and(|v| {
            v.strip_prefix('v').is_some_and(|n| {
                (1..=3).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit())
            })
        })
        && parts.next().is_some_and(|w| {
            (3..=12).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_lowercase())
        })
        && parts.next().is_some_and(|k| matches!(k, "exp" | "mod"))
        && parts
            .next()
            .is_some_and(|s| matches!(s, "mini" | "midi" | "maxi"))
        && parts.next().is_some_and(|l| matches!(l, "tr" | "en"))
        && parts.next().is_some_and(|h| {
            h.len() == 6 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
        && parts.next().is_none();
    ok.then(|| text.to_string())
}

/// A model's code name (kind `mod`, for example `M-v13-moonwalk-mod-midi-tr-8b01de`) in the
/// exact shape, or `None`.
pub(crate) fn clean_model_code_name(raw: Option<&Value>) -> Option<String> {
    clean_code_name(raw).filter(|code| code.split('-').nth(3) == Some("mod"))
}

fn insert_code_name(dst: &mut Map<String, Value>, src: &Map<String, Value>) {
    if let Some(code) = clean_code_name(src.get("code_name")) {
        dst.insert("code_name".into(), json!(code));
    }
}

fn sanitize_stage(raw: Option<&str>) -> &'static str {
    raw.and_then(|s| PUBLIC_STAGES.iter().copied().find(|allowed| *allowed == s))
        .unwrap_or("idle")
}

fn sanitize_project_experience_brief(raw: &Value) -> Option<Value> {
    let obj = raw.as_object()?;
    let stage = sanitize_stage(obj.get("stage").and_then(Value::as_str));
    let summary = sanitize_text(
        obj.get("summary").and_then(Value::as_str),
        default_summary_for_stage(stage),
        500,
        false,
    );
    let mut clean = Map::new();
    for key in ["experience_id", "name", "updated_at"] {
        if let Some(v) = obj.get(key).filter(|v| v.is_string()) {
            clean.insert(key.into(), v.clone());
        }
    }
    insert_code_name(&mut clean, obj);
    clean.insert("stage".into(), json!(stage));
    clean.insert("summary".into(), json!(summary));
    clean.insert(
        "served".into(),
        json!(obj.get("served").and_then(Value::as_bool).unwrap_or(false)),
    );
    clean.insert(
        "needs_input".into(),
        json!(obj
            .get("needs_input")
            .and_then(Value::as_bool)
            .unwrap_or(stage == "needs_input")),
    );
    Some(Value::Object(clean))
}

/// Strictly allowlisted Project sanitizer. Never forwards internal `memory` or unknown fields.
pub(crate) fn sanitize_project(raw: &Value) -> Value {
    let Some(obj) = raw.as_object() else {
        return json!({});
    };
    let mut clean = Map::new();
    for key in [
        "project_id",
        "slug",
        "name",
        "summary",
        "created_at",
        "updated_at",
    ] {
        if let Some(v) = obj.get(key).filter(|v| v.is_string()) {
            clean.insert(key.into(), v.clone());
        }
    }
    if let Some(ctx) = obj.get("context") {
        if ctx.is_string() || ctx.is_null() {
            clean.insert("context".into(), ctx.clone());
        }
    }
    if let Some(status) = obj
        .get("status")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "active" | "archived"))
    {
        clean.insert("status".into(), json!(status));
    }
    for key in ["experience_count", "live_count"] {
        if let Some(n) = obj.get(key).and_then(Value::as_u64) {
            clean.insert(key.into(), json!(n));
        }
    }
    if let Some(exps) = obj.get("experiences").and_then(Value::as_array) {
        let items: Vec<Value> = exps
            .iter()
            .filter_map(sanitize_project_experience_brief)
            .collect();
        clean.insert("experiences".into(), Value::Array(items));
    }
    Value::Object(clean)
}

pub(crate) fn sanitize_experience_summary(raw: &Value) -> Value {
    let Some(obj) = raw.as_object() else {
        return json!({});
    };
    let stage = sanitize_stage(obj.get("stage").and_then(Value::as_str));
    let summary = sanitize_text(
        obj.get("summary").and_then(Value::as_str),
        default_summary_for_stage(stage),
        500,
        false,
    );
    let mut clean = Map::new();
    for key in ["experience_id", "name", "created_at", "updated_at"] {
        if let Some(v) = obj.get(key).filter(|v| v.is_string()) {
            clean.insert(key.into(), v.clone());
        }
    }
    insert_code_name(&mut clean, obj);
    for key in ["project_id", "project_slug", "served_model_id"] {
        if let Some(v) = obj.get(key) {
            if v.is_string() || v.is_null() {
                clean.insert(key.into(), v.clone());
            }
        }
    }
    clean.insert("stage".into(), json!(stage));
    if let Some(pct) = obj.get("progress_percent") {
        if let Some(n) = pct.as_u64() {
            clean.insert("progress_percent".into(), json!(n.min(100)));
        } else if pct.is_null() {
            clean.insert("progress_percent".into(), Value::Null);
        }
    }
    if let Some(pos) = obj
        .get("queue_position")
        .and_then(Value::as_u64)
        .filter(|n| *n >= 1)
    {
        clean.insert("queue_position".into(), json!(pos));
    }
    clean.insert("summary".into(), json!(summary));
    clean.insert(
        "served".into(),
        json!(obj.get("served").and_then(Value::as_bool).unwrap_or(false)),
    );
    clean.insert(
        "needs_input".into(),
        json!(obj
            .get("needs_input")
            .and_then(Value::as_bool)
            .unwrap_or(stage == "needs_input")),
    );
    clean.insert(
        "auto_serve".into(),
        json!(obj
            .get("auto_serve")
            .and_then(Value::as_bool)
            .unwrap_or(true)),
    );
    clean.insert(
        "pending_updates".into(),
        json!(obj
            .get("pending_updates")
            .and_then(Value::as_u64)
            .unwrap_or(0)),
    );
    Value::Object(clean)
}

/// Strictly allowlisted `ExperienceStatus` sanitizer matching Section 4.1 & backend `experiences.py`.
pub(crate) fn sanitize_experience_status(raw: &Value) -> Value {
    let Some(obj) = raw.as_object() else {
        return json!({});
    };
    let stage = sanitize_stage(obj.get("stage").and_then(Value::as_str));
    let summary = sanitize_text(
        obj.get("summary").and_then(Value::as_str),
        default_summary_for_stage(stage),
        500,
        false,
    );
    let mut clean = Map::new();
    for key in ["experience_id", "name", "created_at", "updated_at"] {
        if let Some(v) = obj.get(key).filter(|v| v.is_string()) {
            clean.insert(key.into(), v.clone());
        }
    }
    insert_code_name(&mut clean, obj);
    if let Some(v) = obj.get("started_at") {
        if let Some(s) = v.as_str().filter(|s| is_safe_public_text(s, 64, false)) {
            clean.insert("started_at".into(), json!(s));
        } else if v.is_null() {
            clean.insert("started_at".into(), Value::Null);
        }
    }
    for key in ["project_id", "project_slug", "served_model_id"] {
        if let Some(v) = obj.get(key) {
            if v.is_string() || v.is_null() {
                clean.insert(key.into(), v.clone());
            }
        }
    }
    clean.insert("stage".into(), json!(stage));
    if let Some(pct) = obj.get("progress_percent") {
        if let Some(n) = pct.as_u64() {
            clean.insert("progress_percent".into(), json!(n.min(100)));
        } else if pct.is_null() {
            clean.insert("progress_percent".into(), Value::Null);
        }
    } else {
        clean.insert("progress_percent".into(), Value::Null);
    }
    if let Some(pos) = obj
        .get("queue_position")
        .and_then(Value::as_u64)
        .filter(|n| *n >= 1)
    {
        clean.insert("queue_position".into(), json!(pos));
    }
    clean.insert("summary".into(), json!(summary));

    // Improvement
    let improvement = obj
        .get("improvement")
        .and_then(Value::as_object)
        .and_then(|imp| {
            let verdict = imp.get("verdict").and_then(Value::as_str).filter(|v| {
                matches!(*v, "improved" | "no_measurable_gain" | "inconclusive")
            })?;
            let confidence = imp
                .get("confidence")
                .and_then(Value::as_str)
                .filter(|c| matches!(*c, "high" | "moderate" | "low"))
                .unwrap_or("moderate");
            let fallback = match verdict {
                "improved" => "Beats your current approach on new test cases.",
                "no_measurable_gain" => {
                    "Has not beaten your current approach on new test cases yet."
                }
                _ => "Results on new test cases are too close to call; more context or data may help.",
            };
            let headline = sanitize_text(
                imp.get("headline").and_then(Value::as_str),
                fallback,
                300,
                false,
            );
            Some(json!({
                "verdict": verdict,
                "headline": headline,
                "confidence": confidence,
            }))
        });
    clean.insert("improvement".into(), improvement.unwrap_or(Value::Null));

    // Serving
    let serving = obj.get("serving").and_then(Value::as_object);
    let serving_status = serving
        .and_then(|s| s.get("status"))
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "off" | "starting" | "live" | "stopping"))
        .unwrap_or("off");
    let mut clean_serving = Map::new();
    clean_serving.insert(
        "live".into(),
        json!(serving
            .and_then(|s| s.get("live"))
            .and_then(Value::as_bool)
            .unwrap_or(serving_status == "live")),
    );
    clean_serving.insert("status".into(), json!(serving_status));
    clean_serving.insert(
        "supports_sessions".into(),
        json!(serving
            .and_then(|s| s.get("supports_sessions"))
            .and_then(Value::as_bool)
            .unwrap_or(false)),
    );
    clean_serving.insert(
        "supports_feedback".into(),
        json!(serving
            .and_then(|s| s.get("supports_feedback"))
            .and_then(Value::as_bool)
            .unwrap_or(false)),
    );
    clean_serving.insert(
        "supports_chat".into(),
        json!(serving
            .and_then(|s| s.get("supports_chat"))
            .and_then(Value::as_bool)
            .unwrap_or(false)),
    );
    clean_serving.insert(
        "decisions_count".into(),
        json!(serving
            .and_then(|s| s.get("decisions_count"))
            .and_then(Value::as_u64)
            .unwrap_or(0)),
    );
    clean_serving.insert(
        "live_since".into(),
        serving
            .and_then(|s| s.get("live_since"))
            .filter(|v| v.is_string() || v.is_null())
            .cloned()
            .unwrap_or(Value::Null),
    );
    if let Some(latency) = serving
        .and_then(|s| s.get("latency_ms"))
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0.0)
    {
        clean_serving.insert("latency_ms".into(), json!(latency));
    }
    if let Some(code) = clean_model_code_name(serving.and_then(|s| s.get("model_code_name"))) {
        clean_serving.insert("model_code_name".into(), json!(code));
    }
    clean.insert("serving".into(), Value::Object(clean_serving));

    // Interface schemas (withheld as unit if any restricted term appears)
    let clean_interface = obj
        .get("interface")
        .and_then(Value::as_object)
        .and_then(|iface| {
            let input = iface
                .get("input_schema")
                .filter(|v| v.is_object() && safe_schema(v))
                .cloned();
            let output = iface
                .get("output_schema")
                .filter(|v| v.is_object() && safe_schema(v))
                .cloned();
            if input.is_none() && output.is_none() {
                None
            } else {
                Some(json!({
                    "input_schema": input.unwrap_or(Value::Null),
                    "output_schema": output.unwrap_or(Value::Null),
                }))
            }
        });
    clean.insert("interface".into(), clean_interface.unwrap_or(Value::Null));

    // Clarifying questions
    let mut questions = Vec::new();
    if stage == "needs_input" {
        if let Some(items) = obj.get("questions").and_then(Value::as_array) {
            for (idx, item) in items.iter().take(10).enumerate() {
                let (qid, qtext) = if let Some(s) = item.as_str() {
                    (format!("q{}", idx + 1), s)
                } else if let Some(map) = item.as_object() {
                    let id = map
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| {
                            s.starts_with('q')
                                && s.len() <= 3
                                && s[1..].bytes().all(|b| b.is_ascii_digit())
                        })
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("q{}", idx + 1));
                    let Some(t) = map.get("question").and_then(Value::as_str) else {
                        continue;
                    };
                    (id, t)
                } else {
                    continue;
                };
                let cleaned = qtext
                    .replace("\r\n", " ")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                if is_safe_public_text(&cleaned, 500, false) {
                    questions.push(json!({ "id": qid, "question": cleaned }));
                }
            }
        }
        if questions.is_empty() {
            questions.push(json!({ "id": "q1", "question": DEFAULT_CLARIFYING_QUESTION }));
        }
    }
    clean.insert("questions".into(), Value::Array(questions));

    // Budget (strictly opaque: no hardware counters)
    let budget = obj.get("budget").and_then(Value::as_object);
    let cap_reached = budget
        .and_then(|b| b.get("cap_reached"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    clean.insert(
        "budget".into(),
        json!({
            "cap_reached": cap_reached,
        }),
    );

    clean.insert(
        "pending_updates".into(),
        json!(obj
            .get("pending_updates")
            .and_then(Value::as_u64)
            .unwrap_or(0)),
    );
    clean.insert(
        "auto_serve".into(),
        json!(obj
            .get("auto_serve")
            .and_then(Value::as_bool)
            .unwrap_or(true)),
    );
    clean.insert(
        "auto_resume_on_update".into(),
        json!(obj
            .get("auto_resume_on_update")
            .and_then(Value::as_bool)
            .unwrap_or(true)),
    );
    if let Some(hours) = obj.get("idle_sleep_hours") {
        if let Some(n) = hours.as_u64() {
            clean.insert("idle_sleep_hours".into(), json!(n));
        } else if hours.is_null() {
            clean.insert("idle_sleep_hours".into(), Value::Null);
        }
    } else {
        clean.insert("idle_sleep_hours".into(), Value::Null);
    }

    // Recent activity (agent/system items strictly filtered; user entries preserved)
    let mut activity = Vec::new();
    if let Some(items) = obj.get("recent_activity").and_then(Value::as_array) {
        for item in items.iter().rev().take(25).rev() {
            let Some(m) = item.as_object() else {
                continue;
            };
            let (Some(at), Some(actor), Some(kind), Some(text)) = (
                m.get("at").and_then(Value::as_str),
                m.get("actor").and_then(Value::as_str),
                m.get("kind").and_then(Value::as_str),
                m.get("text").and_then(Value::as_str),
            ) else {
                continue;
            };
            if !matches!(actor, "user" | "agent" | "system") {
                continue;
            }
            if actor != "user" && !is_safe_public_text(text, 240, false) {
                continue;
            }
            activity.push(json!({
                "at": at,
                "actor": actor,
                "kind": kind,
                "text": text,
            }));
        }
    }
    clean.insert("recent_activity".into(), Value::Array(activity));
    clean.insert(
        "files_count".into(),
        json!(obj.get("files_count").and_then(Value::as_u64).unwrap_or(0)),
    );
    if let Some(raw_training) = obj.get("training") {
        if raw_training.is_null() {
            clean.insert("training".into(), Value::Null);
        } else if let Some(clean_training) = raw_training.as_object().and_then(sanitize_training) {
            clean.insert("training".into(), Value::Object(clean_training));
        }
    }

    Value::Object(clean)
}

fn has_training_internal_token(text: &str) -> bool {
    let normalized = icu_normalizer::ComposingNormalizer::new_nfkc().normalize(text);
    normalized
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| matches!(word, "lr" | "grpo"))
}

fn clean_training_text(raw: &str, limit: usize) -> Option<String> {
    let candidate = raw
        .replace("\r\n", "\n")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if is_safe_public_text(&candidate, limit, false) && !has_training_internal_token(&candidate) {
        Some(candidate)
    } else {
        None
    }
}

fn clean_training_name(raw: &str) -> Option<String> {
    let candidate = raw.trim();
    if candidate.is_empty() || candidate.chars().count() > 100 {
        return None;
    }
    if crate::http::public_text(candidate)
        && !contains_forbidden(candidate)
        && !has_training_internal_token(candidate)
    {
        Some(candidate.to_string())
    } else {
        None
    }
}

fn insert_finite_f64(dst: &mut Map<String, Value>, src: &Map<String, Value>, key: &str) {
    if let Some(n) = src
        .get(key)
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
    {
        dst.insert(key.into(), json!(n));
    }
}

fn insert_nonneg_f64(dst: &mut Map<String, Value>, src: &Map<String, Value>, key: &str) {
    if let Some(n) = src
        .get(key)
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0.0)
    {
        dst.insert(key.into(), json!(n));
    }
}

fn sanitize_training(obj: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut clean = Map::new();
    for key in [
        "round",
        "total_rounds",
        "step",
        "total_steps",
        "episodes",
        "stale_rounds",
        "actors",
        "rollouts",
        "simulations",
    ] {
        if let Some(n) = obj.get(key).and_then(Value::as_u64) {
            clean.insert(key.into(), json!(n));
        }
    }
    for key in ["adaptive", "beats_baseline"] {
        if let Some(b) = obj.get(key).and_then(Value::as_bool) {
            clean.insert(key.into(), json!(b));
        }
    }
    if let Some(phase) = obj.get("phase").and_then(Value::as_str).filter(|s| {
        matches!(
            *s,
            "warmup" | "improving" | "plateau_watch" | "converged" | "plateau" | "budget_limit"
        )
    }) {
        clean.insert("phase".into(), json!(phase));
    }
    for key in ["elapsed_seconds", "eta_seconds", "episodes_per_sec"] {
        insert_nonneg_f64(&mut clean, obj, key);
    }

    if let Some(best) = obj.get("best").and_then(Value::as_object) {
        let mut clean_best = Map::new();
        for key in ["round", "step"] {
            if let Some(n) = best.get(key).and_then(Value::as_u64) {
                clean_best.insert(key.into(), json!(n));
            }
        }
        for key in ["score", "difference"] {
            insert_finite_f64(&mut clean_best, best, key);
        }
        if !clean_best.is_empty() {
            clean.insert("best".into(), Value::Object(clean_best));
        }
    }

    if let Some(points) = obj.get("points").and_then(Value::as_array) {
        let start = points.len().saturating_sub(2000);
        let mut out = Vec::with_capacity(points.len() - start);
        for item in &points[start..] {
            let Some(pt) = item.as_object() else {
                continue;
            };
            let mut clean_pt = Map::new();
            for key in ["step", "round", "episodes"] {
                if let Some(n) = pt.get(key).and_then(Value::as_u64) {
                    clean_pt.insert(key.into(), json!(n));
                }
            }
            for key in ["elapsed_seconds", "margin", "episodes_per_sec"] {
                insert_nonneg_f64(&mut clean_pt, pt, key);
            }
            for key in [
                "policy_score",
                "selection_score",
                "baseline_score",
                "difference",
            ] {
                insert_finite_f64(&mut clean_pt, pt, key);
            }
            if !clean_pt.is_empty() {
                out.push(Value::Object(clean_pt));
            }
        }
        if !out.is_empty() {
            clean.insert("points".into(), Value::Array(out));
        }
    }

    if let Some(ckpts) = obj.get("checkpoints").and_then(Value::as_array) {
        let start = ckpts.len().saturating_sub(200);
        let mut out = Vec::with_capacity(ckpts.len() - start);
        for item in &ckpts[start..] {
            let Some(ckpt) = item.as_object() else {
                continue;
            };
            let mut clean_ckpt = Map::new();
            if let Some(name) = ckpt
                .get("name")
                .and_then(Value::as_str)
                .and_then(clean_training_name)
            {
                clean_ckpt.insert("name".into(), json!(name));
            }
            for key in ["round", "step"] {
                if let Some(n) = ckpt.get(key).and_then(Value::as_u64) {
                    clean_ckpt.insert(key.into(), json!(n));
                }
            }
            for key in ["score", "difference"] {
                insert_finite_f64(&mut clean_ckpt, ckpt, key);
            }
            if let Some(is_best) = ckpt.get("best").and_then(Value::as_bool) {
                clean_ckpt.insert("best".into(), json!(is_best));
            }
            if let Some(at) = ckpt
                .get("at")
                .and_then(Value::as_str)
                .filter(|s| is_safe_public_text(s, 64, false))
            {
                clean_ckpt.insert("at".into(), json!(at));
            }
            if !clean_ckpt.is_empty() {
                out.push(Value::Object(clean_ckpt));
            }
        }
        if !out.is_empty() {
            clean.insert("checkpoints".into(), Value::Array(out));
        }
    }

    if let Some(events) = obj.get("events").and_then(Value::as_array) {
        let start = events.len().saturating_sub(200);
        let mut out = Vec::with_capacity(events.len() - start);
        for item in &events[start..] {
            let Some(ev) = item.as_object() else {
                continue;
            };
            let Some(message) = ev
                .get("message")
                .and_then(Value::as_str)
                .and_then(|s| clean_training_text(s, 300))
            else {
                continue;
            };
            let mut clean_ev = Map::new();
            if let Some(at) = ev
                .get("at")
                .and_then(Value::as_str)
                .filter(|s| is_safe_public_text(s, 64, false))
            {
                clean_ev.insert("at".into(), json!(at));
            }
            insert_nonneg_f64(&mut clean_ev, ev, "elapsed_seconds");
            if let Some(kind) = ev.get("kind").and_then(Value::as_str).filter(|k| {
                !k.is_empty()
                    && k.len() <= 40
                    && k.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            }) {
                clean_ev.insert("kind".into(), json!(kind));
            }
            clean_ev.insert("message".into(), json!(message));
            out.push(Value::Object(clean_ev));
        }
        if !out.is_empty() {
            clean.insert("events".into(), Value::Array(out));
        }
    }

    if let Some(learned) = obj.get("learned").and_then(Value::as_array) {
        let mut out = Vec::new();
        for item in learned.iter().take(50) {
            if let Some(text) = item.as_str().and_then(|s| clean_training_text(s, 300)) {
                out.push(json!(text));
            }
        }
        if !out.is_empty() {
            clean.insert("learned".into(), Value::Array(out));
        }
    }

    (!clean.is_empty()).then_some(clean)
}

/// Sanitize a `GET /v1/usage/tokens` response so only locked contract fields
/// survive and experience names pass the public text gate.
pub(crate) fn sanitize_token_usage(raw: &Value) -> Value {
    let Some(obj) = raw.as_object() else {
        return json!({
            "organization_id": "",
            "window_days": 14,
            "totals": {},
            "daily": [],
            "by_experience": [],
        });
    };
    let mut clean = Map::new();
    clean.insert(
        "organization_id".into(),
        json!(obj
            .get("organization_id")
            .and_then(Value::as_str)
            .unwrap_or("")),
    );
    clean.insert(
        "window_days".into(),
        json!(obj.get("window_days").and_then(Value::as_u64).unwrap_or(14)),
    );

    let raw_totals = obj.get("totals").and_then(Value::as_object);
    let mut totals = Map::new();
    for key in [
        "all_time_tokens",
        "today_tokens",
        "week_tokens",
        "serving_tokens",
        "serving_today_tokens",
        "serving_week_tokens",
        "training_tokens",
        "training_today_tokens",
        "training_week_tokens",
        "serving_requests_all_time",
        "serving_requests_today",
        "serving_requests_week",
    ] {
        let n = raw_totals
            .and_then(|t| t.get(key))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        totals.insert(key.into(), json!(n));
    }
    clean.insert("totals".into(), Value::Object(totals));

    let mut daily = Vec::new();
    if let Some(rows) = obj.get("daily").and_then(Value::as_array) {
        for item in rows.iter().take(90) {
            let Some(row) = item.as_object() else {
                continue;
            };
            let date = row
                .get("date")
                .and_then(Value::as_str)
                .filter(|s| is_safe_public_text(s, 32, false))
                .unwrap_or("");
            let mut clean_row = Map::new();
            clean_row.insert("date".into(), json!(date));
            for key in [
                "total_tokens",
                "prompt_tokens",
                "completion_tokens",
                "serving_tokens",
                "training_tokens",
                "serving_requests",
            ] {
                let n = row.get(key).and_then(Value::as_u64).unwrap_or(0);
                clean_row.insert(key.into(), json!(n));
            }
            daily.push(Value::Object(clean_row));
        }
    }
    clean.insert("daily".into(), Value::Array(daily));

    let mut by_experience = Vec::new();
    if let Some(rows) = obj.get("by_experience").and_then(Value::as_array) {
        for item in rows.iter().take(200) {
            let Some(row) = item.as_object() else {
                continue;
            };
            let exp_id = row
                .get("experience_id")
                .and_then(Value::as_str)
                .filter(|s| is_safe_public_text(s, 128, false))
                .unwrap_or("");
            let exp_name = row
                .get("experience_name")
                .and_then(Value::as_str)
                .map(|s| {
                    s.chars()
                        .filter(|c| !c.is_control())
                        .take(200)
                        .collect::<String>()
                })
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    if exp_id.is_empty() {
                        "Experience".to_string()
                    } else {
                        exp_id.to_string()
                    }
                });
            let updated_at = row
                .get("updated_at")
                .and_then(Value::as_str)
                .filter(|s| is_safe_public_text(s, 64, false))
                .map(|s| json!(s))
                .unwrap_or(Value::Null);
            let last_used_at = row
                .get("last_used_at")
                .and_then(Value::as_str)
                .filter(|s| is_safe_public_text(s, 64, false))
                .map(|s| json!(s))
                .unwrap_or(Value::Null);
            by_experience.push(json!({
                "experience_id": exp_id,
                "experience_name": exp_name,
                "served": row.get("served").and_then(Value::as_bool).unwrap_or(false),
                "updated_at": updated_at,
                "total_tokens": row.get("total_tokens").and_then(Value::as_u64).unwrap_or(0),
                "serving_tokens": row.get("serving_tokens").and_then(Value::as_u64).unwrap_or(0),
                "serving_requests": row.get("serving_requests").and_then(Value::as_u64).unwrap_or(0),
                "last_used_at": last_used_at,
            }));
        }
    }
    clean.insert("by_experience".into(), Value::Array(by_experience));

    Value::Object(clean)
}

pub(crate) fn sanitize_experience_file(raw: &Value) -> Value {
    let Some(obj) = raw.as_object() else {
        return json!({});
    };
    let mut clean = Map::new();
    if let Some(v) = obj
        .get("file_id")
        .or_else(|| obj.get("id"))
        .filter(|v| v.is_string())
    {
        clean.insert("file_id".into(), v.clone());
    }
    if let Some(kind) = obj.get("kind").and_then(Value::as_str) {
        let public_kind = if kind == "data" { "data" } else { "context" };
        clean.insert("kind".into(), json!(public_kind));
    }
    for key in ["name", "content_type", "created_at"] {
        if let Some(v) = obj.get(key).filter(|v| v.is_string()) {
            clean.insert(key.into(), v.clone());
        }
    }
    if let Some(status) = obj
        .get("status")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "pending" | "ready"))
    {
        clean.insert("status".into(), json!(status));
    }
    if let Some(size) = obj.get("size_bytes").and_then(Value::as_u64) {
        clean.insert("size_bytes".into(), json!(size));
    }
    if let Some(v) = obj.get("uploaded_at") {
        if v.is_string() || v.is_null() {
            clean.insert("uploaded_at".into(), v.clone());
        }
    }
    Value::Object(clean)
}

pub(crate) fn sanitize_experience_update_item(raw: &Value) -> Value {
    let Some(obj) = raw.as_object() else {
        return json!({});
    };
    let mut clean = Map::new();
    for key in ["update_id", "message", "created_at"] {
        if let Some(v) = obj.get(key).filter(|v| v.is_string()) {
            clean.insert(key.into(), v.clone());
        }
    }
    if let Some(seq) = obj.get("seq").and_then(Value::as_u64) {
        clean.insert("seq".into(), json!(seq));
    }
    if let Some(kind) = obj
        .get("kind")
        .and_then(Value::as_str)
        .filter(|k| STORED_UPDATE_KINDS.contains(k))
    {
        clean.insert("kind".into(), json!(kind));
    }
    if let Some(fids) = obj.get("file_ids").and_then(Value::as_array) {
        let list: Vec<Value> = fids
            .iter()
            .filter_map(|v| v.as_str().map(|s| json!(s)))
            .collect();
        clean.insert("file_ids".into(), Value::Array(list));
    } else {
        clean.insert("file_ids".into(), json!([]));
    }
    Value::Object(clean)
}

pub(crate) fn sanitize_experience_update_response(raw: &Value) -> Value {
    let Some(obj) = raw.as_object() else {
        return json!({});
    };
    let stage = sanitize_stage(obj.get("stage").and_then(Value::as_str));
    let summary = sanitize_text(
        obj.get("summary").and_then(Value::as_str),
        default_summary_for_stage(stage),
        500,
        false,
    );
    let mut clean = Map::new();
    for key in ["experience_id", "update_id", "created_at"] {
        if let Some(v) = obj.get(key).filter(|v| v.is_string()) {
            clean.insert(key.into(), v.clone());
        }
    }
    if let Some(seq) = obj.get("update_seq").and_then(Value::as_u64) {
        clean.insert("update_seq".into(), json!(seq));
    }
    if let Some(kind) = obj
        .get("kind")
        .and_then(Value::as_str)
        .filter(|k| UPDATE_KINDS.contains(k))
    {
        clean.insert("kind".into(), json!(kind));
    }
    clean.insert("stage".into(), json!(stage));
    clean.insert("summary".into(), json!(summary));
    if let Some(action) = obj
        .get("resume_action")
        .and_then(Value::as_str)
        .filter(|a| {
            matches!(
                *a,
                "queued"
                    | "coalesced"
                    | "scheduled_after_current"
                    | "recorded_only"
                    | "budget_capped"
                    | "queued_when_slot_free"
            )
        })
    {
        clean.insert("resume_action".into(), json!(action));
    }
    let files = obj
        .get("files_uploaded")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(sanitize_experience_file).collect())
        .unwrap_or_default();
    clean.insert("files_uploaded".into(), Value::Array(files));
    Value::Object(clean)
}

/// Strictly allowlisted Experience decision sanitizer. Never forwards `search_stats` or internal fields.
pub(crate) fn sanitize_experience_decision(raw: &Value) -> Value {
    let Some(obj) = raw.as_object() else {
        return json!({});
    };
    let mut clean = Map::new();
    for key in ["experience_id", "decision_id"] {
        if let Some(v) = obj.get(key) {
            if v.as_str().is_some_and(crate::http::public_text) {
                clean.insert(key.into(), v.clone());
            } else if v.is_null() {
                clean.insert(key.into(), Value::Null);
            }
        }
    }
    if let Some(action) = obj.get("action") {
        clean.insert("action".into(), action.clone());
    }
    for key in ["confidence", "value", "latency_ms"] {
        if let Some(v) = obj.get(key) {
            if v.as_f64().is_some_and(f64::is_finite) {
                clean.insert(key.into(), v.clone());
            } else if v.is_null() {
                clean.insert(key.into(), Value::Null);
            }
        }
    }
    if let Some(agrees) = obj.get("agrees_with_taken") {
        if agrees.is_boolean() || agrees.is_null() {
            clean.insert("agrees_with_taken".into(), agrees.clone());
        }
    }
    if let Some(alts) = obj.get("alternatives").and_then(Value::as_array) {
        let mut out = Vec::with_capacity(alts.len());
        for entry in alts {
            let Some(action) = entry.get("action") else {
                continue;
            };
            let mut item = json!({ "action": action });
            for k in ["probability", "prob"] {
                if let Some(v) = entry
                    .get(k)
                    .filter(|v| v.is_null() || v.as_f64().is_some_and(f64::is_finite))
                {
                    item[k] = v.clone();
                }
            }
            out.push(item);
        }
        clean.insert("alternatives".into(), Value::Array(out));
    }
    Value::Object(clean)
}

pub(crate) fn sanitize_ask_experience(raw: &Value) -> Value {
    let Some(obj) = raw.as_object() else {
        return json!({ "answer": DEFAULT_ASK_FALLBACK });
    };
    let mut clean = Map::new();
    if let Some(v) = obj.get("experience_id").filter(|v| v.is_string()) {
        clean.insert("experience_id".into(), v.clone());
    }
    let answer = sanitize_text(
        obj.get("answer").and_then(Value::as_str),
        DEFAULT_ASK_FALLBACK,
        16_000,
        true,
    );
    clean.insert("answer".into(), json!(answer));
    if let Some(decision) = obj.get("decision") {
        if decision.is_object() {
            clean.insert("decision".into(), sanitize_experience_decision(decision));
        } else {
            clean.insert("decision".into(), Value::Null);
        }
    }
    Value::Object(clean)
}

/// A JSON document given inline, as `@file`, or as `-` for standard input.
pub(crate) fn json_document(raw: &str, option: &str) -> Result<Value> {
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

/// Validate `session_id` (`^[A-Za-z0-9._:-]{1,64}$`).
pub(crate) fn validate_session_id(raw: &str, flag: &str) -> Result<String> {
    let valid = !raw.is_empty()
        && raw.len() <= 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'));
    if !valid {
        return Err(CliError::with_details(
            format!("Invalid value for {flag}"),
            "Use 1 to 64 ASCII letters, digits, '.', '_', ':', or '-'.",
        ));
    }
    Ok(raw.to_string())
}

/// Validate stateful `feedback` JSON object (`extra="forbid"`).
pub(crate) fn validate_feedback(value: &Value, flag: &str) -> Result<Value> {
    let Some(map) = value.as_object() else {
        return Err(CliError::with_details(
            format!("Invalid value for {flag}"),
            "Expected a JSON object.",
        ));
    };
    let mut unknown: Vec<&str> = map
        .keys()
        .map(String::as_str)
        .filter(|k| !FEEDBACK_KEYS.contains(k))
        .collect();
    if !unknown.is_empty() {
        unknown.sort_unstable();
        return Err(CliError::with_details(
            format!("Unknown field(s) in {flag}"),
            format!(
                "Allowed keys: prev_reward, prev_trial_done, trial_idx, trial_tick, prev_action (got {}).",
                unknown.join(", ")
            ),
        ));
    }

    let mut clean = Map::new();
    for (key, val) in map {
        if val.is_null() {
            continue;
        }
        match key.as_str() {
            "prev_reward" => {
                if val.is_boolean() || !val.as_f64().is_some_and(f64::is_finite) {
                    return Err(CliError::with_details(
                        format!("Invalid {flag}.prev_reward"),
                        "Expected a finite number.",
                    ));
                }
                clean.insert(key.clone(), json!(val.as_f64().unwrap()));
            }
            "prev_trial_done" => {
                if !val.is_boolean() {
                    return Err(CliError::with_details(
                        format!("Invalid {flag}.prev_trial_done"),
                        "Expected a boolean (true or false).",
                    ));
                }
                clean.insert(key.clone(), val.clone());
            }
            "trial_idx" => {
                if !val.as_i64().is_some_and(|n| (0..=7).contains(&n)) {
                    return Err(CliError::with_details(
                        format!("Invalid {flag}.trial_idx"),
                        "Expected an integer between 0 and 7.",
                    ));
                }
                clean.insert(key.clone(), val.clone());
            }
            "trial_tick" => {
                if !val.as_i64().is_some_and(|n| (0..=4096).contains(&n)) {
                    return Err(CliError::with_details(
                        format!("Invalid {flag}.trial_tick"),
                        "Expected an integer between 0 and 4096.",
                    ));
                }
                clean.insert(key.clone(), val.clone());
            }
            "prev_action" => {
                if !val.is_object() {
                    return Err(CliError::with_details(
                        format!("Invalid {flag}.prev_action"),
                        "Expected a JSON object.",
                    ));
                }
                clean.insert(key.clone(), val.clone());
            }
            _ => unreachable!("unknown keys rejected above"),
        }
    }
    Ok(Value::Object(clean))
}

/// JSON Schema for `decide.feedback` exposed by `spine mcp`.
pub(crate) fn feedback_json_schema() -> Value {
    json!({
        "type": "object",
        "description": "Optional, for multi-step runs: how the previous step went, so the next answer can adapt.",
        "properties": {
            "prev_reward": { "type": "number", "description": "How good the previous step's result was; higher is better." },
            "prev_trial_done": { "type": "boolean", "description": "True if the previous step finished the current attempt." },
            "trial_idx": { "type": "integer", "minimum": 0, "maximum": 7, "description": "Which attempt this is within the session, starting at 0." },
            "trial_tick": { "type": "integer", "minimum": 0, "maximum": 4096, "description": "Step number within the current attempt, starting at 0." },
            "prev_action": { "type": "object", "description": "The action you took in the previous step." }
        },
        "additionalProperties": false
    })
}

/// Validate a plain upload filename matching backend `_clean_plain_filename`.
pub(crate) fn validate_plain_filename(name: &str, label: &str) -> Result<String> {
    let cleaned = icu_normalizer::ComposingNormalizer::new_nfc()
        .normalize(name)
        .trim()
        .to_string();
    if cleaned.is_empty()
        || cleaned == "."
        || cleaned == ".."
        || cleaned.starts_with('.')
        || cleaned.chars().count() > 200
        || cleaned
            .chars()
            .any(|c| matches!(c, '/' | '\\') || c.is_control())
    {
        return Err(CliError::with_details(
            format!("Invalid file name for {label}"),
            "Use a plain file name (1..200 chars) without folders, control characters, or a leading dot.",
        ));
    }
    Ok(cleaned)
}

/// Canonicalize and safety-check a local file path for MCP upload:
/// - Rejects directory traversal (`..`) in the supplied path.
/// - Resolves symlinks via `canonicalize` and checks BOTH raw and canonical paths.
/// - Requires a regular, non-empty file within `MCP_MAX_LOCAL_FILE_BYTES`.
/// - Refuses secret/credential files and restricted directories (`.env`, `*.pem`, `*.key`,
///   `.ssh`, `.aws`, `.kube`, `.spine`, `.gnupg`, `ACCESS`, `/etc/`, `/proc/`, `/dev/`).
pub(crate) fn validate_mcp_local_file(
    raw_path: &str,
    override_name: Option<&str>,
) -> Result<(PathBuf, String, u64)> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(CliError::new("File path must be a non-empty string."));
    }
    let supplied = Path::new(trimmed);
    if supplied
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(CliError::with_details(
            "Refusing to upload path containing '..'",
            "Pass a direct file path without parent directory traversal.",
        ));
    }
    if is_sensitive_path(supplied) {
        return Err(CliError::with_details(
            "Refusing to upload a sensitive or secret file",
            format!("{} is blocked by client upload safety checks.", trimmed),
        ));
    }
    let canonical = fs::canonicalize(supplied).map_err(|e| {
        CliError::with_details("Cannot upload local file", format!("{trimmed}: {e}"))
    })?;
    if is_sensitive_path(&canonical) {
        return Err(CliError::with_details(
            "Refusing to upload a sensitive or secret file",
            format!("{} resolves to a blocked path.", trimmed),
        ));
    }
    let meta = fs::metadata(&canonical).map_err(|e| {
        CliError::with_details("Cannot inspect local file", format!("{trimmed}: {e}"))
    })?;
    if !meta.is_file() {
        return Err(CliError::with_details(
            "Cannot upload this path",
            format!("{trimmed}: must be a regular file."),
        ));
    }
    let size = meta.len();
    if size == 0 {
        return Err(CliError::with_details(
            "Cannot upload empty file",
            format!("{trimmed}: file is empty."),
        ));
    }
    if size > MCP_MAX_LOCAL_FILE_BYTES {
        return Err(CliError::with_details(
            "File exceeds upload size limit",
            format!("{trimmed}: file is larger than the 5 GiB upload limit."),
        ));
    }
    let raw_name = match override_name {
        Some(n) => n,
        None => canonical
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| CliError::new("File name is not valid UTF-8."))?,
    };
    let clean_name = validate_plain_filename(raw_name, "file")?;
    if is_sensitive_filename(&clean_name) {
        return Err(CliError::with_details(
            "Refusing to upload a sensitive or secret file",
            format!("'{clean_name}' is blocked by client upload safety checks."),
        ));
    }
    Ok((canonical, clean_name, size))
}

fn is_sensitive_path(path: &Path) -> bool {
    let components: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(os) => os.to_str().map(str::to_string),
            _ => None,
        })
        .collect();

    // System pseudo-filesystems & sensitive system dirs (absolute paths only;
    // relative workspace paths like `dev/metrics.csv` or `etc/rules.md` are
    // checked again after `canonicalize`).
    if path.is_absolute() {
        if let Some(first) = components.first() {
            if matches!(first.as_str(), "proc" | "dev" | "sys") {
                return true;
            }
            if first == "etc"
                || (first == "private" && components.get(1).is_some_and(|s| s == "etc"))
            {
                return true;
            }
        }
    }

    for seg in &components {
        let lower = seg.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            ".ssh" | ".gnupg" | ".aws" | ".kube" | ".spine" | ".docker" | ".git"
        ) {
            return true;
        }
        if seg == "ACCESS" {
            return true;
        }
    }

    if let Some(last) = components.last() {
        if is_sensitive_filename(last) {
            return true;
        }
    }
    false
}

fn is_sensitive_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == ".env"
        || lower.starts_with(".env.")
        || lower.ends_with(".env")
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
        || lower.ends_with(".p12")
        || lower.ends_with(".pfx")
        || lower.ends_with(".jks")
        || lower.ends_with(".kdbx")
    {
        return true;
    }
    matches!(
        lower.as_str(),
        "id_rsa"
            | "id_rsa.pub"
            | "id_ed25519"
            | "id_ecdsa"
            | "id_dsa"
            | "credentials.json"
            | "credentials"
            | ".netrc"
            | ".npmrc"
            | ".pypirc"
            | ".git-credentials"
            | ".htpasswd"
            | "shadow"
            | "passwd"
            | "master.key"
            | "secrets.json"
            | "secrets.yaml"
            | "secrets.yml"
            | "secrets.toml"
            | "secret.json"
            | "tokens.json"
            | "token.json"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_names_stay_hidden_and_the_public_name_is_shown() {
        for internal in [
            "mythein_agent",
            "the Mythein agent stopped",
            "mythein-agent",
            "training_spine_engine",
        ] {
            assert!(contains_forbidden(internal), "{internal:?} is shown");
        }
        for public in [
            "Cerebellar",
            "Spine by Cerebellar",
            "Cerebellar Superintelligence",
            "Cerebellar agent",
            "Spine needs a quick clarification before continuing.",
        ] {
            assert!(!contains_forbidden(public), "{public:?} is hidden");
        }
    }

    #[test]
    fn zero_leak_denylist_catches_internal_terms_and_allows_plain_prose() {
        for forbidden in [
            "Using experience_runtime with entity_transformer",
            "Trained with PPO and AdamW on cuda fp32",
            "Loaded /tmp/experience.so",
            "See ~/work/run.yaml",
            "bundle_version=1 safetensors checkpoint",
            "meta_rl ada_rl lpg_disco muzero",
            "league_kl=0.05 comm_vocab=4 physics2d",
            "resolved_capabilities and capabilities",
            "project_memory and sibling_experiences",
            "resume_layout_hash=abc",
            "ValueError: traceback in worker",
            "http://127.0.0.1:8080/internal",
            "localhost:5432 postgres",
            "ｅｘｐｅｒｉｅｎｃｅ_ｒｕｎｔｉｍｅ",
            "RL² adaptation",
            "abi_1 module",
        ] {
            assert!(
                contains_forbidden(forbidden),
                "expected forbidden: {forbidden}"
            );
        }

        for safe in [
            "Training is underway and improving against your current approach.",
            "Ready and live.",
            "Beats your current approach on new test cases.",
            "Bu istek serbest metin ve Python kodu yazmayı gerektiriyor; şu an yalnızca verilen kayıt ve verilerden doğrudan seçim veya karar üreten işler destekleniyor.",
            "When two orders share a deadline, should fragile orders go first?",
            "Order 2/3 of the stock before 18:00.",
            "This model currently supports the standard latency tier only.",
            "Stateful session options and feedback are only supported by stateful models.",
        ] {
            assert!(!contains_forbidden(safe), "should be safe: {safe}");
        }
    }

    #[test]
    fn code_names_pass_only_in_the_exact_shape() {
        for good in [
            "M-v13-moonwalk-exp-midi-tr-3fa9c2",
            "M-v13-moonwalk-mod-midi-tr-8b01de",
            "M-v1-abc-exp-mini-en-000000",
            "M-v999-abcdefghijkl-mod-maxi-en-abcdef",
        ] {
            assert_eq!(clean_code_name(Some(&json!(good))).as_deref(), Some(good));
        }
        for bad in [
            json!(null),
            json!(42),
            json!(""),
            json!("m-v13-moonwalk-exp-midi-tr-3fa9c2"),
            json!("M-13-moonwalk-exp-midi-tr-3fa9c2"),
            json!("M-v1000-moonwalk-exp-midi-tr-3fa9c2"),
            json!("M-v13-mo-exp-midi-tr-3fa9c2"),
            json!("M-v13-abcdefghijklm-exp-midi-tr-3fa9c2"),
            json!("M-v13-Moonwalk-exp-midi-tr-3fa9c2"),
            json!("M-v13-moonwalk-run-midi-tr-3fa9c2"),
            json!("M-v13-moonwalk-exp-mega-tr-3fa9c2"),
            json!("M-v13-moonwalk-exp-midi-de-3fa9c2"),
            json!("M-v13-moonwalk-exp-midi-tr-3FA9C2"),
            json!("M-v13-moonwalk-exp-midi-tr-3fa9c"),
            json!("M-v13-moonwalk-exp-midi-tr-3fa9c2-x"),
            json!(" M-v13-moonwalk-exp-midi-tr-3fa9c2"),
        ] {
            assert_eq!(clean_code_name(Some(&bad)), None, "{bad}");
        }
        assert_eq!(clean_code_name(None), None);

        let summary = sanitize_experience_summary(&json!({
            "experience_id": "e-1",
            "name": "Order dispatch",
            "code_name": "M-v13-moonwalk-exp-midi-tr-3fa9c2",
        }));
        assert_eq!(summary["name"], "Order dispatch");
        assert_eq!(summary["code_name"], "M-v13-moonwalk-exp-midi-tr-3fa9c2");
        let status = sanitize_experience_status(&json!({
            "experience_id": "e-1",
            "name": "Order dispatch",
            "code_name": "/tmp/experience.so",
        }));
        assert!(status.get("code_name").is_none());
        assert_eq!(status["name"], "Order dispatch");
        let with_model = sanitize_experience_status(&json!({
            "experience_id": "e-1",
            "name": "Order dispatch",
            "serving": {"live": true, "status": "live", "model_code_name": "M-v13-moonwalk-mod-midi-tr-8b01de"},
        }));
        assert_eq!(
            with_model["serving"]["model_code_name"],
            "M-v13-moonwalk-mod-midi-tr-8b01de"
        );
        for bad in [
            json!("M-v13-moonwalk-exp-midi-tr-3fa9c2"),
            json!("model-7"),
            json!(null),
        ] {
            let clean = sanitize_experience_status(&json!({
                "experience_id": "e-1",
                "serving": {"live": false, "status": "off", "model_code_name": bad},
            }));
            assert!(clean["serving"].get("model_code_name").is_none(), "{bad}");
        }
        let older =
            sanitize_experience_status(&json!({"experience_id": "e-1", "name": "Order dispatch"}));
        assert!(older.get("code_name").is_none());
        assert!(older["serving"].get("model_code_name").is_none());
        let project = sanitize_project(&json!({
            "project_id": "p-1",
            "experiences": [
                {"experience_id": "e-1", "name": "A", "code_name": "M-v13-moonwalk-exp-midi-tr-3fa9c2"},
                {"experience_id": "e-2", "name": "B", "code_name": "not-a-code-name"},
                {"experience_id": "e-3", "name": "C", "code_name": null}
            ]
        }));
        assert_eq!(
            project["experiences"][0]["code_name"],
            "M-v13-moonwalk-exp-midi-tr-3fa9c2"
        );
        assert!(project["experiences"][1].get("code_name").is_none());
        assert!(project["experiences"][2].get("code_name").is_none());
    }

    #[test]
    fn sanitize_experience_status_enforces_strict_allowlist_and_fallback() {
        let raw = json!({
            "experience_id": "exp-1",
            "project_id": "prj-1",
            "name": "Peak Routing",
            "stage": "needs_input",
            "summary": "Failed loading /tmp/experience.so on cuda",
            "capabilities": {"runtime": "experience_runtime"},
            "resolved_capabilities": {"encoder": "entity_transformer"},
            "memory": "secret agent notes",
            "project_memory": "secret project notes",
            "bundle_version": 1,
            "questions": [
                {"id": "q1", "question": "Which optimizer and learning_rate do you prefer?"},
                {"id": "q2", "question": "Should fragile orders beat bulk orders on ties?"}
            ],
            "serving": {
                "live": false,
                "status": "off",
                "supports_sessions": true,
                "endpoint_url": "http://10.0.0.5:9000"
            },
            "interface": {
                "input_schema": {"type": "object", "properties": {"queue": {"type": "integer"}}},
                "output_schema": {"type": "object", "note": "uses experience_runtime"}
            },
            "budget": {"used_gpu_hours": 0.5, "cap_gpu_hours": 10.0, "cap_reached": false},
            "recent_activity": [
                {"at": "2026-12-18T00:00:00Z", "actor": "user", "kind": "update", "text": "We tried batching."},
                {"at": "2026-12-18T00:01:00Z", "actor": "agent", "kind": "note", "text": "Switched to entity_transformer"},
                {"at": "2026-12-18T00:02:00Z", "actor": "agent", "kind": "note", "text": "Need one quick clarification."}
            ]
        });
        let clean = sanitize_experience_status(&raw);
        let serialized = clean.to_string();
        assert!(!serialized.contains("experience_runtime"), "{serialized}");
        assert!(!serialized.contains("entity_transformer"), "{serialized}");
        assert!(!serialized.contains("capabilities"), "{serialized}");
        assert!(!serialized.contains("bundle_version"), "{serialized}");
        assert!(!serialized.contains("project_memory"), "{serialized}");
        assert!(!serialized.contains("endpoint_url"), "{serialized}");
        assert!(!serialized.contains("optimizer"), "{serialized}");
        assert_eq!(
            clean["summary"],
            "Spine needs a quick clarification before continuing."
        );
        assert_eq!(clean["questions"].as_array().unwrap().len(), 1);
        assert_eq!(
            clean["questions"][0]["question"],
            "Should fragile orders beat bulk orders on ties?"
        );
        assert!(clean["interface"]["input_schema"].is_object());
        assert!(clean["interface"]["output_schema"].is_null());
        assert_eq!(clean["recent_activity"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn sanitize_experience_status_sanitizes_training_and_blocks_leaks() {
        let raw = json!({
            "experience_id": "exp-2",
            "name": "Lean4 Proof Search",
            "stage": "training",
            "started_at": "2026-12-18T11:00:00Z",
            "training": {
                "round": 4,
                "total_rounds": 8,
                "step": 36,
                "total_steps": 64,
                "elapsed_seconds": 220.0,
                "eta_seconds": 168.0,
                "gpu_hours_used": 1.08,
                "cpu_hours_used": 0.0,
                "actors": 64,
                "rollouts": 12480,
                "simulations": 54000,
                "episodes_per_sec": 252.0,
                "secret_lr": 0.0003,
                "algorithm": "grpo",
                "best": { "round": 4, "step": 36, "score": -844.0, "difference": 68.0, "path": "/tmp/x" },
                "points": [
                    {
                        "step": 1, "round": 1, "elapsed_seconds": 6.0,
                        "policy_score": -942.0, "selection_score": -955.0,
                        "baseline_score": -912.0, "difference": -30.0,
                        "margin": 8.2, "episodes": 1500, "episodes_per_sec": 248.0,
                        "entropy": 0.42
                    },
                    { "step": 2, "policy_score": -900.0, "elapsed_seconds": -5.0 }
                ],
                "checkpoints": [
                    { "name": "round-002", "round": 2, "step": 16, "score": -887.7, "difference": 24.3, "best": false, "at": "2026-12-18T11:02:00Z" },
                    { "name": "/tmp/secret.safetensors", "round": 4, "step": 36, "score": -844.0, "best": true }
                ],
                "events": [
                    { "at": "2026-12-18T11:00:52Z", "elapsed_seconds": 52.0, "kind": "eval", "message": "Eval round 1: -916.5 (-4.5 vs base) - best" },
                    { "elapsed_seconds": 60.0, "kind": "debug", "message": "Set lr=3e-4 with PPO on cuda" }
                ],
                "learned": [
                    "Decomposing multi-step algebraic goals into intermediate lemmas improved proof closure rate.",
                    "Adjusted lr=1e-4 for grpo stability."
                ]
            }
        });
        let clean = sanitize_experience_status(&raw);
        let serialized = clean.to_string();
        for forbidden in [
            "secret_lr",
            "algorithm",
            "grpo",
            "entropy",
            "safetensors",
            "lr=3e-4",
            "lr=1e-4",
            "PPO",
            "cuda",
            "/tmp/x",
        ] {
            assert!(
                !serialized.contains(forbidden),
                "leaked {forbidden}:\n{serialized}"
            );
        }
        assert_eq!(clean["started_at"], "2026-12-18T11:00:00Z");
        let t = clean["training"].as_object().unwrap();
        assert_eq!(t["round"], 4);
        assert_eq!(t["actors"], 64);
        assert_eq!(t["rollouts"], 12480);
        assert_eq!(t["simulations"], 54000);
        assert_eq!(t["best"]["score"], -844.0);
        assert!(t["points"][1].get("elapsed_seconds").is_none());
        assert_eq!(t["checkpoints"][0]["name"], "round-002");
        assert!(t["checkpoints"][1].get("name").is_none());
        assert_eq!(t["checkpoints"][1]["best"], true);
        assert_eq!(t["events"].as_array().unwrap().len(), 1);
        assert_eq!(t["learned"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn session_id_and_feedback_validation() {
        assert_eq!(
            validate_session_id("ep_01:agent-a.2", "--session-id").unwrap(),
            "ep_01:agent-a.2"
        );
        assert!(validate_session_id("", "--session-id").is_err());
        assert!(validate_session_id("bad id", "--session-id").is_err());
        assert!(validate_session_id(&"a".repeat(65), "--session-id").is_err());

        let fb = validate_feedback(
            &json!({
                "prev_reward": 1.5,
                "prev_trial_done": true,
                "trial_idx": 2,
                "trial_tick": 120,
                "prev_action": {"move": "north"}
            }),
            "--feedback",
        )
        .unwrap();
        assert_eq!(fb["trial_idx"], 2);
        assert!(validate_feedback(&json!({"trial_idx": 8}), "--feedback").is_err());
        assert!(validate_feedback(&json!({"trial_tick": 4097}), "--feedback").is_err());
        assert!(validate_feedback(&json!({"extra": 1}), "--feedback").is_err());
        assert!(validate_feedback(&json!({"prev_reward": true}), "--feedback").is_err());
    }

    #[test]
    fn mcp_local_file_validation_blocks_secrets_traversal_and_special_files() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("dispatch.csv");
        fs::write(&good, "a,b\n1,2\n").unwrap();
        let (canon, name, size) = validate_mcp_local_file(good.to_str().unwrap(), None).unwrap();
        assert_eq!(name, "dispatch.csv");
        assert_eq!(size, 8);
        assert!(canon.is_file());

        let env_file = dir.path().join(".env");
        fs::write(&env_file, "SECRET=1\n").unwrap();
        assert!(validate_mcp_local_file(env_file.to_str().unwrap(), None).is_err());

        let pem_file = dir.path().join("prod.pem");
        fs::write(&pem_file, "key\n").unwrap();
        assert!(validate_mcp_local_file(pem_file.to_str().unwrap(), None).is_err());

        let access_dir = dir.path().join("ACCESS");
        fs::create_dir_all(&access_dir).unwrap();
        let access_file = access_dir.join("notes.txt");
        fs::write(&access_file, "secret\n").unwrap();
        assert!(validate_mcp_local_file(access_file.to_str().unwrap(), None).is_err());

        let traversal = format!("{}/../dispatch.csv", dir.path().display());
        assert!(validate_mcp_local_file(&traversal, None).is_err());

        let empty = dir.path().join("empty.csv");
        fs::write(&empty, "").unwrap();
        assert!(validate_mcp_local_file(empty.to_str().unwrap(), None).is_err());

        assert!(validate_mcp_local_file(dir.path().to_str().unwrap(), None).is_err());

        assert!(!is_sensitive_path(Path::new("dev/metrics.csv")));
        assert!(!is_sensitive_path(Path::new("etc/rules.md")));
        assert!(is_sensitive_path(Path::new("/etc/passwd")));
        assert!(is_sensitive_path(Path::new("/private/etc/hosts")));
        assert!(is_sensitive_path(Path::new("/dev/null")));
    }

    #[test]
    fn improved_model_phrase_does_not_match_d_model() {
        assert!(is_safe_public_text(
            "Training finished with an improved model.",
            240,
            false
        ));
        assert!(is_safe_public_text(
            "Training finished. Preparing the winning model to go live.",
            240,
            false
        ));
        assert!(!is_safe_public_text("Set d_model = 512", 240, false));
        assert!(!is_safe_public_text("Set d model to 512", 240, false));
    }

    #[test]
    fn sanitize_training_preserves_adaptive_fields_and_drops_invalid_phase() {
        let raw = json!({
            "experience_id": "11111111-1111-4111-8111-111111111111",
            "stage": "training",
            "progress_percent": 42,
            "summary": "Training in progress: round 3, 640 steps, 5120 episodes (improving).",
            "training": {
                "round": 3,
                "step": 640,
                "episodes": 5120,
                "episodes_per_sec": 32.5,
                "elapsed_seconds": 157.0,
                "adaptive": true,
                "phase": "improving",
                "beats_baseline": true,
                "stale_rounds": 0
            }
        });
        let clean = sanitize_experience_status(&raw);
        let t = clean["training"].as_object().unwrap();
        assert_eq!(t["adaptive"], true);
        assert_eq!(t["phase"], "improving");
        assert_eq!(t["beats_baseline"], true);
        assert_eq!(t["episodes"], 5120);
        assert_eq!(t["stale_rounds"], 0);

        let bad_phase = json!({
            "stage": "training",
            "training": {
                "round": 1,
                "phase": "muzero_internal"
            }
        });
        let clean_bad = sanitize_experience_status(&bad_phase);
        assert!(clean_bad["training"].get("phase").is_none());
    }
}
