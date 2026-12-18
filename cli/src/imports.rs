//! External data importers for `spine task import`: Langfuse, LangSmith and
//! Hugging Face Datasets.
//!
//! Provider credentials stay on this machine and are sent only to the configured
//! provider host over HTTPS (or loopback HTTP for local testing), never to the
//! Spine API or storage upload links.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde_json::{json, Map, Value};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
use url::Url;

use crate::error::{CliError, Result};
use crate::http::{external_agent, parse_external_url};

pub const DEFAULT_LANGFUSE_HOST: &str = "https://cloud.langfuse.com";
pub const DEFAULT_LANGSMITH_HOST: &str = "https://api.smith.langchain.com";
pub const DEFAULT_HF_HOST: &str = "https://datasets-server.huggingface.co";

const MAX_TRACE_LIMIT: usize = 10_000;
const MAX_HF_LIMIT: usize = 50_000;
const LANGFUSE_PAGE_SIZE: usize = 100;
const LANGSMITH_PAGE_SIZE: usize = 100;
const HF_PAGE_SIZE: usize = 100;
const LANGSMITH_FEEDBACK_BATCH: usize = 50;

/// Parsed `--min-score KEY=VALUE` filter.
#[derive(Debug, Clone, PartialEq)]
pub struct ScoreThreshold {
    pub key: String,
    pub min_value: f64,
}

impl ScoreThreshold {
    pub fn parse(raw: &str) -> Result<Self> {
        let Some((key, value)) = raw.split_once('=') else {
            return Err(CliError::with_details(
                "Invalid --min-score filter",
                format!("Expected KEY=NUMBER (for example user-feedback=1), got '{raw}'."),
            ));
        };
        let key = key.trim();
        if key.is_empty() {
            return Err(CliError::with_details(
                "Invalid --min-score filter",
                "The score name before '=' must not be empty.",
            ));
        }
        let min_value: f64 = value.trim().parse().map_err(|_| {
            CliError::with_details(
                "Invalid --min-score filter",
                format!("Expected a number after '=' in '{raw}'."),
            )
        })?;
        if !min_value.is_finite() {
            return Err(CliError::with_details(
                "Invalid --min-score filter",
                format!("The threshold in '{raw}' must be a finite number."),
            ));
        }
        Ok(Self {
            key: key.to_string(),
            min_value,
        })
    }
}

/// What the user asked to import, validated at the boundary.
#[derive(Debug, Clone)]
pub enum ImportSource {
    Langfuse(LangfuseOptions),
    LangSmith(LangSmithOptions),
    HuggingFace(HuggingFaceOptions),
}

#[derive(Debug, Clone)]
pub struct LangfuseOptions {
    pub host: String,
    pub public_key: String,
    pub secret_key: String,
    pub tags: Vec<String>,
    pub environment: Option<String>,
    pub trace_name: Option<String>,
    pub user_id: Option<String>,
    pub session_id: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub min_scores: Vec<ScoreThreshold>,
    pub only_scored: bool,
    pub limit: usize,
    pub include_io: bool,
    pub fetch_observations: bool,
}

#[derive(Debug, Clone)]
pub struct LangSmithOptions {
    pub host: String,
    pub api_key: String,
    pub project: Option<String>,
    pub tags: Vec<String>,
    pub filter: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub min_scores: Vec<ScoreThreshold>,
    pub only_scored: bool,
    pub limit: usize,
    pub include_io: bool,
    pub fetch_children: bool,
}

#[derive(Debug, Clone)]
pub struct HuggingFaceOptions {
    pub host: String,
    pub dataset: String,
    pub config: Option<String>,
    pub split: Option<String>,
    pub offset: usize,
    pub limit: usize,
    pub token: Option<String>,
}

/// Output target for an import: upload to a Spine experience, write locally, or both.
#[derive(Debug, Clone)]
pub struct ImportTarget {
    pub experience_id: Option<String>,
    pub output: Option<PathBuf>,
    pub file_name: Option<String>,
    pub include_summary: bool,
}

/// Normalized records and metadata produced by an importer.
#[derive(Debug, Clone)]
pub struct ImportBundle {
    pub source: &'static str,
    pub data_filename: String,
    pub summary_filename: String,
    pub records: Vec<Value>,
    pub summary_markdown: String,
    pub stats: Value,
}

pub fn fetch(source: &ImportSource, file_name_override: Option<&str>) -> Result<ImportBundle> {
    let mut bundle = match source {
        ImportSource::Langfuse(options) => fetch_langfuse(options)?,
        ImportSource::LangSmith(options) => fetch_langsmith(options)?,
        ImportSource::HuggingFace(options) => fetch_huggingface(options)?,
    };
    if let Some(name) = file_name_override {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(CliError::with_details(
                "Invalid --name",
                "Give a plain file name such as traces.jsonl.",
            ));
        }
        bundle.data_filename = trimmed.to_string();
        bundle.summary_filename = summary_name_for(trimmed);
    }
    Ok(bundle)
}

pub fn normalize_timestamp(raw: &str, flag: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.len() == 10 {
        let candidate = format!("{trimmed}T00:00:00Z");
        if OffsetDateTime::parse(&candidate, &Rfc3339).is_ok() {
            return Ok(candidate);
        }
    }
    if OffsetDateTime::parse(trimmed, &Rfc3339).is_ok() {
        return Ok(trimmed.to_string());
    }
    Err(CliError::with_details(
        format!("Invalid {flag} timestamp"),
        format!("Use YYYY-MM-DD or RFC 3339 (for example 2026-12-01T00:00:00Z), got '{raw}'."),
    ))
}

pub fn serialize_jsonl(records: &[Value]) -> String {
    let mut out = String::new();
    for record in records {
        out.push_str(&serde_json::to_string(record).expect("JSON value serializes"));
        out.push('\n');
    }
    out
}

pub fn summary_name_for(data_filename: &str) -> String {
    let stem = data_filename
        .rsplit_once('.')
        .filter(|(s, _)| !s.is_empty())
        .map_or(data_filename, |(s, _)| s);
    format!("{stem}_summary.md")
}

fn sanitize_filename_stem(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = false;
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('_');
            prev_sep = true;
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "dataset".to_string()
    } else {
        trimmed.chars().take(60).collect()
    }
}

// ------------------------------------------------------------------ Langfuse

fn fetch_langfuse(opts: &LangfuseOptions) -> Result<ImportBundle> {
    if opts.limit == 0 || opts.limit > MAX_TRACE_LIMIT {
        return Err(CliError::with_details(
            "Invalid --limit",
            format!("Choose a trace limit between 1 and {MAX_TRACE_LIMIT}."),
        ));
    }
    let base = parse_external_url(&opts.host, "Langfuse")?;
    let auth = format!(
        "Basic {}",
        base64_encode(format!("{}:{}", opts.public_key, opts.secret_key).as_bytes())
    );
    let agent = external_agent();

    let mut records = Vec::new();
    let mut fetched_traces = 0usize;
    let mut page = 1usize;

    while records.len() < opts.limit {
        let page_limit = LANGFUSE_PAGE_SIZE.min(opts.limit - records.len()).max(20);
        let mut query: Vec<(String, String)> = vec![
            ("page".into(), page.to_string()),
            ("limit".into(), page_limit.to_string()),
        ];
        for tag in &opts.tags {
            query.push(("tags".into(), tag.clone()));
        }
        if let Some(env) = &opts.environment {
            query.push(("environment".into(), env.clone()));
        }
        if let Some(name) = &opts.trace_name {
            query.push(("name".into(), name.clone()));
        }
        if let Some(user_id) = &opts.user_id {
            query.push(("userId".into(), user_id.clone()));
        }
        if let Some(session_id) = &opts.session_id {
            query.push(("sessionId".into(), session_id.clone()));
        }
        if let Some(from) = &opts.from {
            query.push(("fromTimestamp".into(), from.clone()));
        }
        if let Some(to) = &opts.to {
            query.push(("toTimestamp".into(), to.clone()));
        }

        let payload = get_json_auth(
            &agent,
            &base,
            &["api", "public", "traces"],
            &query,
            &[("Authorization", &auth)],
            "Langfuse",
        )?;
        let Some(items) = payload.get("data").and_then(Value::as_array) else {
            return Err(CliError::with_details(
                "Langfuse returned an unexpected response",
                "Expected a JSON object with a 'data' array from GET /api/public/traces.",
            ));
        };
        if items.is_empty() {
            break;
        }
        for item in items {
            if records.len() >= opts.limit {
                break;
            }
            fetched_traces += 1;
            let detailed = if opts.fetch_observations && needs_langfuse_detail(item) {
                if let Some(id) = item.get("id").and_then(Value::as_str) {
                    get_json_auth(
                        &agent,
                        &base,
                        &["api", "public", "traces", id],
                        &[],
                        &[("Authorization", &auth)],
                        "Langfuse",
                    )
                    .unwrap_or_else(|_| item.clone())
                } else {
                    item.clone()
                }
            } else {
                item.clone()
            };

            let normalized = normalize_langfuse_trace(&detailed, opts.include_io);
            if matches_trace_filters(&normalized, opts.only_scored, &opts.min_scores) {
                records.push(normalized);
            }
        }

        let total_pages = payload
            .get("meta")
            .and_then(|m| m.get("totalPages"))
            .and_then(Value::as_u64)
            .map(|n| n as usize);
        if total_pages.is_some_and(|tp| page >= tp) || items.len() < page_limit {
            break;
        }
        page += 1;
    }

    if records.is_empty() {
        return Err(CliError::with_details(
            "No Langfuse traces matched",
            format!(
                "Scanned {fetched_traces} trace(s) from {}. Check project keys, tags, time range or score filters.",
                opts.host
            ),
        ));
    }

    let (summary_markdown, stats) = summarize_traces(
        "langfuse",
        &opts.host,
        fetched_traces,
        &records,
        opts.include_io,
    );
    Ok(ImportBundle {
        source: "langfuse",
        data_filename: "langfuse_traces.jsonl".to_string(),
        summary_filename: "langfuse_traces_summary.md".to_string(),
        records,
        summary_markdown,
        stats,
    })
}

fn needs_langfuse_detail(trace: &Value) -> bool {
    let obs_are_ids = trace
        .get("observations")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty() && arr.iter().any(Value::is_string));
    let scores_are_ids = trace
        .get("scores")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty() && arr.iter().any(Value::is_string));
    obs_are_ids || scores_are_ids
}

fn normalize_langfuse_trace(trace: &Value, include_io: bool) -> Value {
    let mut scores_map = Map::new();
    let mut expected_output: Option<Value> = None;
    let mut has_correction = false;

    if let Some(scores) = trace.get("scores").and_then(Value::as_array) {
        for score in scores {
            let Some(obj) = score.as_object() else {
                continue;
            };
            let data_type = obj
                .get("dataType")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_uppercase();
            if data_type == "CORRECTION" {
                has_correction = true;
                if let Some(val) = obj
                    .get("stringValue")
                    .or_else(|| obj.get("comment"))
                    .or_else(|| obj.get("value"))
                    .filter(|v| !v.is_null())
                {
                    expected_output = Some(val.clone());
                }
                continue;
            }
            let Some(name) = obj.get("name").and_then(Value::as_str) else {
                continue;
            };
            if let Some(v) = obj.get("value").filter(|v| v.is_number() || v.is_boolean()) {
                scores_map.insert(name.to_string(), bool_or_number(v));
            } else if let Some(s) = obj.get("stringValue").and_then(Value::as_str) {
                scores_map.insert(name.to_string(), Value::String(s.to_string()));
            }
        }
    }

    let mut spans = Vec::new();
    let mut input_tokens: u64 = 0;
    let mut output_tokens: u64 = 0;
    let mut total_tokens: u64 = 0;
    let mut summed_cost = 0.0f64;
    let mut has_token_counts = false;
    let mut has_span_cost = false;

    if let Some(observations) = trace.get("observations").and_then(Value::as_array) {
        for obs in observations {
            let Some(obj) = obs.as_object() else {
                continue;
            };
            let mut span = Map::new();
            let kind = obj
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("span")
                .to_ascii_lowercase();
            span.insert("type".into(), json!(kind));
            if let Some(name) = obj.get("name").and_then(Value::as_str) {
                span.insert("name".into(), json!(name));
            }
            if let Some(model) = obj.get("model").and_then(Value::as_str) {
                span.insert("model".into(), json!(model));
            }
            let status = obj
                .get("level")
                .and_then(Value::as_str)
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_else(|| "default".to_string());
            span.insert("status".into(), json!(status));

            if let Some(lat_ms) = observation_latency_ms(obj) {
                span.insert("latency_ms".into(), json!(round2(lat_ms)));
            }
            let usage = obj.get("usageDetails").or_else(|| obj.get("usage"));
            if let Some(usage_obj) = usage.and_then(Value::as_object) {
                let in_tok = u64_of_any(usage_obj, &["input", "promptTokens", "inputTokens"]);
                let out_tok =
                    u64_of_any(usage_obj, &["output", "completionTokens", "outputTokens"]);
                let tot_tok = u64_of_any(usage_obj, &["total", "totalTokens"])
                    .or_else(|| in_tok.zip(out_tok).map(|(a, b)| a + b));
                if let Some(v) = in_tok {
                    span.insert("input_tokens".into(), json!(v));
                    input_tokens = input_tokens.saturating_add(v);
                    has_token_counts = true;
                }
                if let Some(v) = out_tok {
                    span.insert("output_tokens".into(), json!(v));
                    output_tokens = output_tokens.saturating_add(v);
                    has_token_counts = true;
                }
                if let Some(v) = tot_tok {
                    span.insert("total_tokens".into(), json!(v));
                    total_tokens = total_tokens.saturating_add(v);
                    has_token_counts = true;
                }
            }
            if let Some(cost) = f64_of_any(obj, &["calculatedTotalCost", "totalCost"]) {
                span.insert("cost_usd".into(), json!(round6(cost)));
                summed_cost += cost;
                has_span_cost = true;
            }
            if include_io {
                if let Some(inp) = obj.get("input").filter(|v| !v.is_null()) {
                    span.insert("input".into(), inp.clone());
                }
                if let Some(out) = obj.get("output").filter(|v| !v.is_null()) {
                    span.insert("output".into(), out.clone());
                }
            }
            spans.push(Value::Object(span));
        }
    }

    let mut metrics = Map::new();
    if let Some(lat_sec) = trace.get("latency").and_then(Value::as_f64) {
        metrics.insert("latency_ms".into(), json!(round2(lat_sec * 1000.0)));
    }
    if has_token_counts {
        metrics.insert("input_tokens".into(), json!(input_tokens));
        metrics.insert("output_tokens".into(), json!(output_tokens));
        metrics.insert(
            "total_tokens".into(),
            json!(if total_tokens > 0 {
                total_tokens
            } else {
                input_tokens.saturating_add(output_tokens)
            }),
        );
    }
    if let Some(cost) = trace.get("totalCost").and_then(Value::as_f64) {
        metrics.insert("cost_usd".into(), json!(round6(cost)));
    } else if has_span_cost {
        metrics.insert("cost_usd".into(), json!(round6(summed_cost)));
    }

    let mut metadata = Map::new();
    if let Some(raw_meta) = trace.get("metadata").and_then(Value::as_object) {
        for (k, v) in raw_meta {
            metadata.insert(k.clone(), v.clone());
        }
    }
    for (src, dst) in [
        ("environment", "environment"),
        ("release", "release"),
        ("version", "version"),
        ("userId", "user_id"),
    ] {
        if let Some(v) = trace
            .get(src)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            metadata.entry(dst.to_string()).or_insert_with(|| json!(v));
        }
    }

    let tags: Vec<Value> = trace
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| json!(s))
                .collect()
        })
        .unwrap_or_default();

    let mut record = Map::new();
    record.insert("record_type".into(), json!("trace"));
    record.insert("source".into(), json!("langfuse"));
    if let Some(id) = trace.get("id").and_then(Value::as_str) {
        record.insert("trace_id".into(), json!(id));
    }
    if let Some(sid) = trace.get("sessionId").and_then(Value::as_str) {
        record.insert("session_id".into(), json!(sid));
    }
    if let Some(ts) = trace.get("timestamp").and_then(Value::as_str) {
        record.insert("timestamp".into(), json!(ts));
    }
    if let Some(name) = trace.get("name").and_then(Value::as_str) {
        record.insert("name".into(), json!(name));
    }
    record.insert("tags".into(), Value::Array(tags));
    record.insert("metadata".into(), Value::Object(metadata));
    record.insert("metrics".into(), Value::Object(metrics));
    record.insert("scores".into(), Value::Object(scores_map));
    record.insert("spans".into(), Value::Array(spans));
    record.insert(
        "io_summary".into(),
        build_io_summary(trace.get("input"), trace.get("output"), has_correction),
    );
    if include_io {
        if let Some(inp) = trace.get("input").filter(|v| !v.is_null()) {
            record.insert("input".into(), inp.clone());
        }
        if let Some(out) = trace.get("output").filter(|v| !v.is_null()) {
            record.insert("output".into(), out.clone());
        }
        if let Some(exp) = expected_output {
            record.insert("expected_output".into(), exp);
        }
    }
    Value::Object(record)
}

// ----------------------------------------------------------------- LangSmith

fn fetch_langsmith(opts: &LangSmithOptions) -> Result<ImportBundle> {
    if opts.limit == 0 || opts.limit > MAX_TRACE_LIMIT {
        return Err(CliError::with_details(
            "Invalid --limit",
            format!("Choose a run limit between 1 and {MAX_TRACE_LIMIT}."),
        ));
    }
    let base = parse_external_url(&opts.host, "LangSmith")?;
    let agent = external_agent();
    let headers = [("X-Api-Key", opts.api_key.as_str())];

    let session_id = match &opts.project {
        Some(project) => Some(resolve_langsmith_project(&agent, &base, project, &headers)?),
        None => None,
    };

    let mut raw_runs = Vec::new();
    let mut cursor: Option<String> = None;

    while raw_runs.len() < opts.limit {
        let page_limit = LANGSMITH_PAGE_SIZE.min(opts.limit - raw_runs.len()).max(20);
        let mut body = Map::new();
        body.insert("is_root".into(), json!(true));
        body.insert("limit".into(), json!(page_limit));
        if let Some(sid) = &session_id {
            body.insert("session".into(), json!([sid]));
        }
        if let Some(filter) = &opts.filter {
            body.insert("filter".into(), json!(filter));
        }
        if let Some(from) = &opts.from {
            body.insert("start_time".into(), json!(from));
        }
        if let Some(to) = &opts.to {
            body.insert("end_time".into(), json!(to));
        }
        if let Some(cur) = &cursor {
            body.insert("cursor".into(), json!(cur));
        }

        let payload = post_json_auth(
            &agent,
            &base,
            &["api", "v1", "runs", "query"],
            &Value::Object(body),
            &headers,
            "LangSmith",
        )?;
        let Some(runs) = payload.get("runs").and_then(Value::as_array) else {
            return Err(CliError::with_details(
                "LangSmith returned an unexpected response",
                "Expected a JSON object with a 'runs' array from POST /api/v1/runs/query.",
            ));
        };
        if runs.is_empty() {
            break;
        }
        for run in runs {
            if raw_runs.len() >= opts.limit {
                break;
            }
            if tags_match_run(run, &opts.tags) {
                raw_runs.push(run.clone());
            }
        }
        cursor = payload
            .get("cursor")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
            .map(ToString::to_string);
        if cursor.is_none() {
            break;
        }
    }

    let fetched_runs = raw_runs.len();
    let feedback_by_run = fetch_langsmith_feedback(&agent, &base, &raw_runs, &headers);

    let mut records = Vec::new();
    for run in &raw_runs {
        let run_id = run.get("id").and_then(Value::as_str).unwrap_or("");
        let children = if opts.fetch_children && !run_id.is_empty() {
            fetch_langsmith_children(&agent, &base, run_id, session_id.as_deref(), &headers)
        } else {
            Vec::new()
        };
        let empty = Vec::new();
        let feedback = feedback_by_run.get(run_id).unwrap_or(&empty);
        let normalized = normalize_langsmith_run(run, &children, feedback, opts.include_io);
        if matches_trace_filters(&normalized, opts.only_scored, &opts.min_scores) {
            records.push(normalized);
        }
    }

    if records.is_empty() {
        return Err(CliError::with_details(
            "No LangSmith runs matched",
            format!(
                "Scanned {fetched_runs} root run(s) from {}. Check project name, API key, tags or score filters.",
                opts.host
            ),
        ));
    }

    let (summary_markdown, stats) = summarize_traces(
        "langsmith",
        &opts.host,
        fetched_runs,
        &records,
        opts.include_io,
    );
    Ok(ImportBundle {
        source: "langsmith",
        data_filename: "langsmith_runs.jsonl".to_string(),
        summary_filename: "langsmith_runs_summary.md".to_string(),
        records,
        summary_markdown,
        stats,
    })
}

fn looks_like_uuid(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 36
        && bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[18] == b'-'
        && bytes[23] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| matches!(i, 8 | 13 | 18 | 23) || b.is_ascii_hexdigit())
}

fn resolve_langsmith_project(
    agent: &ureq::Agent,
    base: &Url,
    project: &str,
    headers: &[(&str, &str)],
) -> Result<String> {
    if looks_like_uuid(project) {
        return Ok(project.to_string());
    }
    let query = vec![("name".to_string(), project.to_string())];
    let payload = get_json_auth(
        agent,
        base,
        &["api", "v1", "sessions"],
        &query,
        headers,
        "LangSmith",
    )?;
    if let Some(items) = payload.as_array() {
        if let Some(id) = items
            .iter()
            .find(|s| s.get("name").and_then(Value::as_str) == Some(project))
            .or_else(|| items.first())
            .and_then(|s| s.get("id"))
            .and_then(Value::as_str)
        {
            return Ok(id.to_string());
        }
    }
    Err(CliError::with_details(
        format!("LangSmith project '{project}' was not found"),
        "Check the project name or pass its UUID directly with --project.",
    ))
}

fn fetch_langsmith_children(
    agent: &ureq::Agent,
    base: &Url,
    trace_id: &str,
    session_id: Option<&str>,
    headers: &[(&str, &str)],
) -> Vec<Value> {
    let mut body = Map::new();
    body.insert("trace".into(), json!(trace_id));
    body.insert("is_root".into(), json!(false));
    body.insert("limit".into(), json!(100));
    if let Some(sid) = session_id {
        body.insert("session".into(), json!([sid]));
    }
    match post_json_auth(
        agent,
        base,
        &["api", "v1", "runs", "query"],
        &Value::Object(body),
        headers,
        "LangSmith",
    ) {
        Ok(payload) => payload
            .get("runs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

fn fetch_langsmith_feedback(
    agent: &ureq::Agent,
    base: &Url,
    runs: &[Value],
    headers: &[(&str, &str)],
) -> BTreeMap<String, Vec<Value>> {
    let mut by_run: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let ids: Vec<&str> = runs
        .iter()
        .filter_map(|r| r.get("id").and_then(Value::as_str))
        .collect();
    for chunk in ids.chunks(LANGSMITH_FEEDBACK_BATCH) {
        let mut query: Vec<(String, String)> = chunk
            .iter()
            .map(|id| ("run".to_string(), (*id).to_string()))
            .collect();
        query.push(("limit".to_string(), "100".to_string()));
        if let Ok(payload) = get_json_auth(
            agent,
            base,
            &["api", "v1", "feedback"],
            &query,
            headers,
            "LangSmith",
        ) {
            if let Some(items) = payload.as_array() {
                for item in items {
                    if let Some(rid) = item.get("run_id").and_then(Value::as_str) {
                        by_run
                            .entry(rid.to_string())
                            .or_default()
                            .push(item.clone());
                    }
                }
            }
        }
    }
    by_run
}

fn tags_match_run(run: &Value, required: &[String]) -> bool {
    if required.is_empty() {
        return true;
    }
    let present: BTreeSet<&str> = run
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    required.iter().all(|tag| present.contains(tag.as_str()))
}

fn normalize_langsmith_run(
    run: &Value,
    children: &[Value],
    feedback: &[Value],
    include_io: bool,
) -> Value {
    let mut scores_map = Map::new();
    let mut expected_output: Option<Value> = None;
    let mut has_correction = false;

    for fb in feedback {
        let Some(obj) = fb.as_object() else {
            continue;
        };
        if let Some(corr) = obj.get("correction").filter(|v| !v.is_null()) {
            has_correction = true;
            expected_output = Some(corr.clone());
        }
        let Some(key) = obj.get("key").and_then(Value::as_str) else {
            continue;
        };
        if let Some(score) = obj.get("score").filter(|v| v.is_number() || v.is_boolean()) {
            scores_map.insert(key.to_string(), bool_or_number(score));
        } else if let Some(val) = obj.get("value").filter(|v| !v.is_null()) {
            scores_map.insert(key.to_string(), val.clone());
        }
    }

    let mut spans = Vec::new();
    for child in children {
        let Some(obj) = child.as_object() else {
            continue;
        };
        let mut span = Map::new();
        let kind = obj
            .get("run_type")
            .and_then(Value::as_str)
            .unwrap_or("chain")
            .to_ascii_lowercase();
        span.insert("type".into(), json!(kind));
        if let Some(name) = obj.get("name").and_then(Value::as_str) {
            span.insert("name".into(), json!(name));
        }
        if let Some(model) = langsmith_model(obj) {
            span.insert("model".into(), json!(model));
        }
        let status = if obj.get("error").is_some_and(|v| !v.is_null()) {
            "error"
        } else {
            obj.get("status").and_then(Value::as_str).unwrap_or("ok")
        };
        span.insert("status".into(), json!(status));
        if let Some(lat_ms) = run_latency_ms(obj) {
            span.insert("latency_ms".into(), json!(round2(lat_ms)));
        }
        if let Some(v) = u64_of_any(obj, &["prompt_tokens"]) {
            span.insert("input_tokens".into(), json!(v));
        }
        if let Some(v) = u64_of_any(obj, &["completion_tokens"]) {
            span.insert("output_tokens".into(), json!(v));
        }
        if let Some(v) = u64_of_any(obj, &["total_tokens"]) {
            span.insert("total_tokens".into(), json!(v));
        }
        if let Some(cost) = f64_of_any(obj, &["total_cost"]) {
            span.insert("cost_usd".into(), json!(round6(cost)));
        }
        if include_io {
            if let Some(inp) = obj.get("inputs").filter(|v| !v.is_null()) {
                span.insert("input".into(), inp.clone());
            }
            if let Some(out) = obj.get("outputs").filter(|v| !v.is_null()) {
                span.insert("output".into(), out.clone());
            }
        }
        spans.push(Value::Object(span));
    }

    let mut metrics = Map::new();
    if let Some(obj) = run.as_object() {
        if let Some(lat_ms) = run_latency_ms(obj) {
            metrics.insert("latency_ms".into(), json!(round2(lat_ms)));
        }
        if let Some(v) = u64_of_any(obj, &["prompt_tokens"]) {
            metrics.insert("input_tokens".into(), json!(v));
        }
        if let Some(v) = u64_of_any(obj, &["completion_tokens"]) {
            metrics.insert("output_tokens".into(), json!(v));
        }
        if let Some(v) = u64_of_any(obj, &["total_tokens"]) {
            metrics.insert("total_tokens".into(), json!(v));
        }
        if let Some(cost) = f64_of_any(obj, &["total_cost"]) {
            metrics.insert("cost_usd".into(), json!(round6(cost)));
        }
    }

    let mut metadata = Map::new();
    if let Some(extra_meta) = run
        .get("extra")
        .and_then(|e| e.get("metadata"))
        .and_then(Value::as_object)
    {
        for (k, v) in extra_meta {
            metadata.insert(k.clone(), v.clone());
        }
    }
    if let Some(run_type) = run.get("run_type").and_then(Value::as_str) {
        metadata
            .entry("run_type".to_string())
            .or_insert_with(|| json!(run_type));
    }
    if let Some(status) = run.get("status").and_then(Value::as_str) {
        metadata
            .entry("status".to_string())
            .or_insert_with(|| json!(status));
    }

    let session_id = metadata
        .get("thread_id")
        .or_else(|| metadata.get("conversation_id"))
        .or_else(|| metadata.get("session_id"))
        .and_then(Value::as_str)
        .map(ToString::to_string);

    let tags: Vec<Value> = run
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| json!(s))
                .collect()
        })
        .unwrap_or_default();

    let mut record = Map::new();
    record.insert("record_type".into(), json!("trace"));
    record.insert("source".into(), json!("langsmith"));
    if let Some(id) = run.get("id").and_then(Value::as_str) {
        record.insert("trace_id".into(), json!(id));
    }
    if let Some(sid) = session_id {
        record.insert("session_id".into(), json!(sid));
    }
    if let Some(ts) = run.get("start_time").and_then(Value::as_str) {
        record.insert("timestamp".into(), json!(ts));
    }
    if let Some(name) = run.get("name").and_then(Value::as_str) {
        record.insert("name".into(), json!(name));
    }
    record.insert("tags".into(), Value::Array(tags));
    record.insert("metadata".into(), Value::Object(metadata));
    record.insert("metrics".into(), Value::Object(metrics));
    record.insert("scores".into(), Value::Object(scores_map));
    record.insert("spans".into(), Value::Array(spans));
    record.insert(
        "io_summary".into(),
        build_io_summary(run.get("inputs"), run.get("outputs"), has_correction),
    );
    if include_io {
        if let Some(inp) = run.get("inputs").filter(|v| !v.is_null()) {
            record.insert("input".into(), inp.clone());
        }
        if let Some(out) = run.get("outputs").filter(|v| !v.is_null()) {
            record.insert("output".into(), out.clone());
        }
        if let Some(exp) = expected_output {
            record.insert("expected_output".into(), exp);
        }
    }
    Value::Object(record)
}

fn langsmith_model(obj: &Map<String, Value>) -> Option<String> {
    obj.get("extra")
        .and_then(|e| e.get("metadata"))
        .and_then(|m| m.get("ls_model_name").or_else(|| m.get("model")))
        .and_then(Value::as_str)
        .map(ToString::to_string)
}

// -------------------------------------------------------------- Hugging Face

fn fetch_huggingface(opts: &HuggingFaceOptions) -> Result<ImportBundle> {
    let dataset = opts.dataset.trim();
    if dataset.is_empty()
        || dataset.chars().any(|c| c.is_whitespace() || c.is_control())
        || dataset.contains("..")
    {
        return Err(CliError::with_details(
            "Invalid Hugging Face dataset name",
            "Pass a Hub dataset identifier such as 'gradiated/yoda' or 'owner/name'.",
        ));
    }
    if opts.limit == 0 || opts.limit > MAX_HF_LIMIT {
        return Err(CliError::with_details(
            "Invalid --limit",
            format!("Choose a row limit between 1 and {MAX_HF_LIMIT}."),
        ));
    }
    let base = parse_external_url(&opts.host, "Hugging Face Datasets Server")?;
    let agent = external_agent();
    let bearer = opts.token.as_ref().map(|t| format!("Bearer {t}"));
    let headers: Vec<(&str, &str)> = match bearer.as_deref() {
        Some(value) => vec![("Authorization", value)],
        None => Vec::new(),
    };

    let (config, split) = resolve_hf_config_split(
        &agent,
        &base,
        dataset,
        opts.config.as_deref(),
        opts.split.as_deref(),
        &headers,
    )?;

    let mut records = Vec::new();
    let mut offset = opts.offset;
    let mut total_available: Option<u64> = None;

    while records.len() < opts.limit {
        let chunk = HF_PAGE_SIZE.min(opts.limit - records.len());
        let query = vec![
            ("dataset".to_string(), dataset.to_string()),
            ("config".to_string(), config.clone()),
            ("split".to_string(), split.clone()),
            ("offset".to_string(), offset.to_string()),
            ("length".to_string(), chunk.to_string()),
        ];
        let payload = get_json_auth(
            &agent,
            &base,
            &["rows"],
            &query,
            &headers,
            "Hugging Face Datasets Server",
        )?;
        if total_available.is_none() {
            total_available = payload.get("num_rows_total").and_then(Value::as_u64);
        }
        let Some(rows) = payload.get("rows").and_then(Value::as_array) else {
            return Err(CliError::with_details(
                "Hugging Face returned an unexpected response",
                "Expected a JSON object with a 'rows' array from GET /rows.",
            ));
        };
        if rows.is_empty() {
            break;
        }
        for entry in rows {
            if records.len() >= opts.limit {
                break;
            }
            if let Some(row) = entry.get("row") {
                if row.is_object() {
                    records.push(row.clone());
                } else {
                    records.push(json!({"value": row}));
                }
            }
        }
        offset += rows.len();
        if rows.len() < chunk {
            break;
        }
    }

    if records.is_empty() {
        return Err(CliError::with_details(
            "No Hugging Face rows returned",
            format!(
                "Dataset '{dataset}' (config '{config}', split '{split}', offset {}) returned 0 rows.",
                opts.offset
            ),
        ));
    }

    let info_payload = get_json_auth(
        &agent,
        &base,
        &["info"],
        &[
            ("dataset".to_string(), dataset.to_string()),
            ("config".to_string(), config.clone()),
        ],
        &headers,
        "Hugging Face Datasets Server",
    )
    .ok();

    let stem = format!(
        "{}_{}",
        sanitize_filename_stem(dataset),
        sanitize_filename_stem(&split)
    );
    let data_filename = format!("{stem}.jsonl");
    let summary_filename = format!("{stem}_summary.md");
    let (summary_markdown, stats) = summarize_hf(
        dataset,
        &config,
        &split,
        opts.offset,
        total_available,
        &records,
        info_payload.as_ref(),
    );

    Ok(ImportBundle {
        source: "huggingface",
        data_filename,
        summary_filename,
        records,
        summary_markdown,
        stats,
    })
}

fn resolve_hf_config_split(
    agent: &ureq::Agent,
    base: &Url,
    dataset: &str,
    config: Option<&str>,
    split: Option<&str>,
    headers: &[(&str, &str)],
) -> Result<(String, String)> {
    if let (Some(c), Some(s)) = (config, split) {
        return Ok((c.to_string(), s.to_string()));
    }
    let payload = get_json_auth(
        agent,
        base,
        &["splits"],
        &[("dataset".to_string(), dataset.to_string())],
        headers,
        "Hugging Face Datasets Server",
    )?;
    let Some(splits) = payload.get("splits").and_then(Value::as_array) else {
        return Err(CliError::with_details(
            "Hugging Face returned an unexpected response",
            "Expected a JSON object with a 'splits' array from GET /splits.",
        ));
    };
    let pairs: Vec<(&str, &str)> = splits
        .iter()
        .filter_map(|item| Some((item.get("config")?.as_str()?, item.get("split")?.as_str()?)))
        .collect();
    if pairs.is_empty() {
        return Err(CliError::with_details(
            format!("No splits found for Hugging Face dataset '{dataset}'"),
            "Check that the dataset exists and, if private or gated, set HF_TOKEN or pass --token.",
        ));
    }

    let wanted_split = split.unwrap_or("train");
    if let Some((c, s)) = pairs
        .iter()
        .find(|(c, s)| config.is_none_or(|wanted| *c == wanted) && *s == wanted_split)
    {
        return Ok(((*c).to_string(), (*s).to_string()));
    }
    if split.is_none() {
        if let Some((c, s)) = pairs
            .iter()
            .find(|(c, _)| config.is_none_or(|wanted| *c == wanted))
        {
            return Ok(((*c).to_string(), (*s).to_string()));
        }
    }
    let available: Vec<String> = pairs.iter().map(|(c, s)| format!("{c}/{s}")).collect();
    Err(CliError::with_details(
        format!("Split '{wanted_split}' was not found in '{dataset}'"),
        format!("Available config/split pairs: {}", available.join(", ")),
    ))
}

// --------------------------------------------------------------- Summarizers

fn summarize_traces(
    source: &str,
    host: &str,
    scanned: usize,
    records: &[Value],
    include_io: bool,
) -> (String, Value) {
    let mut score_sums: BTreeMap<String, (f64, usize)> = BTreeMap::new();
    let mut score_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut span_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut model_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut tag_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut latencies = Vec::new();
    let mut total_cost = 0.0f64;
    let mut cost_count = 0usize;
    let mut total_spans = 0usize;
    let mut scored_records = 0usize;
    let mut corrections = 0usize;

    for rec in records {
        if let Some(scores) = rec.get("scores").and_then(Value::as_object) {
            if !scores.is_empty() {
                scored_records += 1;
            }
            for (k, v) in scores {
                *score_counts.entry(k.clone()).or_default() += 1;
                if let Some(n) = v.as_f64() {
                    let entry = score_sums.entry(k.clone()).or_insert((0.0, 0));
                    entry.0 += n;
                    entry.1 += 1;
                }
            }
        }
        if rec
            .get("io_summary")
            .and_then(|s| s.get("has_correction"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            corrections += 1;
        }
        if let Some(metrics) = rec.get("metrics").and_then(Value::as_object) {
            if let Some(lat) = metrics.get("latency_ms").and_then(Value::as_f64) {
                latencies.push(lat);
            }
            if let Some(cost) = metrics.get("cost_usd").and_then(Value::as_f64) {
                total_cost += cost;
                cost_count += 1;
            }
        }
        if let Some(spans) = rec.get("spans").and_then(Value::as_array) {
            total_spans += spans.len();
            for span in spans {
                let kind = span.get("type").and_then(Value::as_str).unwrap_or("span");
                let name = span
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("(unnamed)");
                *span_counts.entry(format!("{kind}:{name}")).or_default() += 1;
                if let Some(model) = span.get("model").and_then(Value::as_str) {
                    *model_counts.entry(model.to_string()).or_default() += 1;
                }
            }
        }
        if let Some(tags) = rec.get("tags").and_then(Value::as_array) {
            for tag in tags.iter().filter_map(Value::as_str) {
                *tag_counts.entry(tag.to_string()).or_default() += 1;
            }
        }
    }

    let mean_latency_ms = if latencies.is_empty() {
        None
    } else {
        Some(round2(
            latencies.iter().sum::<f64>() / latencies.len() as f64,
        ))
    };

    let mut md = String::new();
    md.push_str(&format!("# Imported {source} traces\n\n"));
    md.push_str(&format!("- **Source:** `{source}` (`{host}`)\n"));
    md.push_str(&format!(
        "- **Imported traces:** {} (scanned {scanned})\n",
        records.len()
    ));
    md.push_str(&format!(
        "- **Scored traces:** {scored_records}, **Corrections:** {corrections}, **Total child spans:** {total_spans}\n"
    ));
    if let Some(lat) = mean_latency_ms {
        md.push_str(&format!("- **Mean latency:** {lat} ms\n"));
    }
    if cost_count > 0 {
        md.push_str(&format!(
            "- **Total reported cost:** ${:.6} across {cost_count} traces\n",
            total_cost
        ));
    }
    md.push_str(&format!(
        "- **Raw IO payloads:** {}\n",
        if include_io {
            "included (--include-io)"
        } else {
            "omitted by default for privacy (io_summary lengths preserved)"
        }
    ));

    if !score_counts.is_empty() {
        md.push_str("\n## Observed scores\n\n| Score | Count | Mean |\n| --- | ---: | ---: |\n");
        for (name, count) in &score_counts {
            let mean = score_sums
                .get(name)
                .filter(|(_, n)| *n > 0)
                .map(|(sum, n)| format!("{:.4}", sum / *n as f64))
                .unwrap_or_else(|| "—".to_string());
            md.push_str(&format!("| `{name}` | {count} | {mean} |\n"));
        }
    }
    if !span_counts.is_empty() {
        md.push_str(
            "\n## Observed spans (decision/tool steps)\n\n| Span | Count |\n| --- | ---: |\n",
        );
        for (span, count) in top_entries(&span_counts, 20) {
            md.push_str(&format!("| `{span}` | {count} |\n"));
        }
    }
    if !model_counts.is_empty() {
        md.push_str("\n## Observed models\n\n| Model | Count |\n| --- | ---: |\n");
        for (model, count) in top_entries(&model_counts, 15) {
            md.push_str(&format!("| `{model}` | {count} |\n"));
        }
    }
    if !tag_counts.is_empty() {
        md.push_str("\n## Tags\n\n");
        let listed: Vec<String> = top_entries(&tag_counts, 20)
            .into_iter()
            .map(|(k, v)| format!("`{k}` ({v})"))
            .collect();
        md.push_str(&listed.join(", "));
        md.push('\n');
    }

    let stats = json!({
        "source": source,
        "scanned": scanned,
        "imported": records.len(),
        "scored": scored_records,
        "corrections": corrections,
        "spans": total_spans,
        "include_io": include_io,
        "score_keys": score_counts.keys().cloned().collect::<Vec<_>>(),
        "models": model_counts.keys().cloned().collect::<Vec<_>>(),
        "mean_latency_ms": mean_latency_ms,
    });
    (md, stats)
}

fn summarize_hf(
    dataset: &str,
    config: &str,
    split: &str,
    offset: usize,
    total_available: Option<u64>,
    records: &[Value],
    info: Option<&Value>,
) -> (String, Value) {
    let mut columns = BTreeSet::new();
    for rec in records {
        if let Some(obj) = rec.as_object() {
            for key in obj.keys() {
                columns.insert(key.clone());
            }
        }
    }
    let description = info
        .and_then(|v| v.get("dataset_info"))
        .and_then(|d| d.get("description"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut md = String::new();
    md.push_str(&format!("# Imported Hugging Face dataset: `{dataset}`\n\n"));
    md.push_str(&format!("- **Dataset:** `{dataset}`\n"));
    md.push_str(&format!("- **Config:** `{config}`\n"));
    md.push_str(&format!("- **Split:** `{split}`\n"));
    md.push_str(&format!(
        "- **Imported rows:** {} (offset {offset}{})\n",
        records.len(),
        total_available
            .map(|n| format!(", total in split: {n}"))
            .unwrap_or_default()
    ));
    if let Some(desc) = description {
        let clipped: String = desc.chars().take(400).collect();
        md.push_str(&format!("\n## Description\n\n{clipped}\n"));
    }
    if !columns.is_empty() {
        md.push_str("\n## Columns\n\n");
        for col in &columns {
            md.push_str(&format!("- `{col}`\n"));
        }
    }

    let stats = json!({
        "source": "huggingface",
        "dataset": dataset,
        "config": config,
        "split": split,
        "offset": offset,
        "imported": records.len(),
        "num_rows_total": total_available,
        "columns": columns.into_iter().collect::<Vec<_>>(),
    });
    (md, stats)
}

fn top_entries(map: &BTreeMap<String, usize>, limit: usize) -> Vec<(&str, usize)> {
    let mut rows: Vec<(&str, usize)> = map.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    rows.truncate(limit);
    rows
}

// ------------------------------------------------------------------- Helpers

fn matches_trace_filters(record: &Value, only_scored: bool, min_scores: &[ScoreThreshold]) -> bool {
    let scores = record.get("scores").and_then(Value::as_object);
    if only_scored && scores.is_none_or(Map::is_empty) {
        return false;
    }
    for req in min_scores {
        let value = scores.and_then(|m| m.get(&req.key)).and_then(Value::as_f64);
        if value.is_none_or(|v| v < req.min_value) {
            return false;
        }
    }
    true
}

fn build_io_summary(input: Option<&Value>, output: Option<&Value>, has_correction: bool) -> Value {
    let mut summary = Map::new();
    summary.insert("input_chars".into(), json!(value_char_len(input)));
    summary.insert("output_chars".into(), json!(value_char_len(output)));
    if let Some(keys) = input.and_then(Value::as_object).map(|o| {
        o.keys()
            .take(16)
            .cloned()
            .map(Value::String)
            .collect::<Vec<_>>()
    }) {
        summary.insert("input_keys".into(), Value::Array(keys));
    }
    if let Some(keys) = output.and_then(Value::as_object).map(|o| {
        o.keys()
            .take(16)
            .cloned()
            .map(Value::String)
            .collect::<Vec<_>>()
    }) {
        summary.insert("output_keys".into(), Value::Array(keys));
    }
    summary.insert("has_correction".into(), json!(has_correction));
    Value::Object(summary)
}

fn value_char_len(value: Option<&Value>) -> usize {
    match value {
        None | Some(Value::Null) => 0,
        Some(Value::String(s)) => s.chars().count(),
        Some(other) => other.to_string().chars().count(),
    }
}

fn bool_or_number(v: &Value) -> Value {
    match v {
        Value::Bool(true) => json!(1.0),
        Value::Bool(false) => json!(0.0),
        other => other.clone(),
    }
}

fn u64_of_any(obj: &Map<String, Value>, keys: &[&str]) -> Option<u64> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_u64))
}

fn f64_of_any(obj: &Map<String, Value>, keys: &[&str]) -> Option<f64> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_f64))
}

fn observation_latency_ms(obj: &Map<String, Value>) -> Option<f64> {
    if let Some(sec) = obj.get("latency").and_then(Value::as_f64) {
        return Some(sec * 1000.0);
    }
    timestamp_diff_ms(
        obj.get("startTime").and_then(Value::as_str),
        obj.get("endTime").and_then(Value::as_str),
    )
}

fn run_latency_ms(obj: &Map<String, Value>) -> Option<f64> {
    timestamp_diff_ms(
        obj.get("start_time").and_then(Value::as_str),
        obj.get("end_time").and_then(Value::as_str),
    )
}

fn timestamp_diff_ms(start: Option<&str>, end: Option<&str>) -> Option<f64> {
    let start = OffsetDateTime::parse(start?, &Rfc3339).ok()?;
    let end = OffsetDateTime::parse(end?, &Rfc3339).ok()?;
    let diff = (end - start).as_seconds_f64() * 1000.0;
    (diff >= 0.0).then_some(diff)
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round6(v: f64) -> f64 {
    (v * 1_000_000.0).round() / 1_000_000.0
}

fn build_url(base: &Url, segments: &[&str], query: &[(String, String)]) -> Url {
    let mut url = base.clone();
    url.path_segments_mut()
        .expect("external base URL was validated as http(s)")
        .pop_if_empty()
        .extend(segments);
    if !query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for (k, v) in query {
            pairs.append_pair(k, v);
        }
    }
    url
}

fn get_json_auth(
    agent: &ureq::Agent,
    base: &Url,
    segments: &[&str],
    query: &[(String, String)],
    headers: &[(&str, &str)],
    provider: &str,
) -> Result<Value> {
    let url = build_url(base, segments, query);
    let mut req = agent
        .request_url("GET", &url)
        .set("Accept", "application/json");
    for (k, v) in headers {
        req = req.set(k, v);
    }
    decode_external_response(req.call(), provider, "GET", segments)
}

fn post_json_auth(
    agent: &ureq::Agent,
    base: &Url,
    segments: &[&str],
    body: &Value,
    headers: &[(&str, &str)],
    provider: &str,
) -> Result<Value> {
    let url = build_url(base, segments, &[]);
    let mut req = agent
        .request_url("POST", &url)
        .set("Accept", "application/json")
        .set("Content-Type", "application/json");
    for (k, v) in headers {
        req = req.set(k, v);
    }
    decode_external_response(
        req.send_string(&body.to_string()),
        provider,
        "POST",
        segments,
    )
}

fn decode_external_response(
    outcome: std::result::Result<ureq::Response, ureq::Error>,
    provider: &str,
    method: &str,
    segments: &[&str],
) -> Result<Value> {
    let path = format!("/{}", segments.join("/"));
    match outcome {
        Ok(response) if (200..300).contains(&response.status()) => {
            let text = response.into_string().map_err(|e| {
                CliError::with_details(
                    format!("{provider} returned an unreadable response"),
                    format!("{method} {path}: {e}"),
                )
            })?;
            serde_json::from_str(&text).map_err(|e| {
                CliError::with_details(
                    format!("{provider} returned a response that is not JSON"),
                    format!("{method} {path}: {e}"),
                )
            })
        }
        Ok(response) => Err(CliError::with_details(
            format!("{provider} answered with HTTP {}", response.status()),
            format!("{method} {path} returned a redirect or non-2xx status."),
        )),
        Err(ureq::Error::Status(status, response)) => {
            let detail = response
                .into_string()
                .ok()
                .map(|s| s.trim().chars().take(240).collect::<String>())
                .filter(|s| !s.is_empty());
            let hint = match status {
                401 | 403 => "Check your provider API credentials and project permissions.",
                404 => "Check the host URL, project, or dataset identifier.",
                429 => "Provider rate limit reached; wait a moment and try again.",
                _ => "Check the provider host and query parameters.",
            };
            let details = match detail {
                Some(d) => format!("{hint}\nDetails: HTTP {status} from {method} {path}: {d}"),
                None => format!("{hint}\nDetails: HTTP {status} from {method} {path}"),
            };
            Err(CliError::with_details(
                format!("{provider} request failed (HTTP {status})"),
                details,
            ))
        }
        Err(ureq::Error::Transport(transport)) => Err(CliError::with_details(
            format!("Could not connect to {provider}"),
            transport.to_string(),
        )),
    }
}

/// Standard RFC 4648 base64 encoder (used for Langfuse HTTP Basic auth).
fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"pk-lf-1:sk-lf-2"), "cGstbGYtMTpzay1sZi0y");
    }

    #[test]
    fn score_threshold_parses_and_rejects_bad_values() {
        let parsed = ScoreThreshold::parse("user-feedback=1").unwrap();
        assert_eq!(parsed.key, "user-feedback");
        assert_eq!(parsed.min_value, 1.0);
        assert!(ScoreThreshold::parse("no-equals").is_err());
        assert!(ScoreThreshold::parse("=1").is_err());
        assert!(ScoreThreshold::parse("k=abc").is_err());
        assert!(ScoreThreshold::parse("k=NaN").is_err());
    }

    #[test]
    fn timestamp_accepts_date_and_rfc3339() {
        assert_eq!(
            normalize_timestamp("2026-12-01", "--from").unwrap(),
            "2026-12-01T00:00:00Z"
        );
        assert_eq!(
            normalize_timestamp("2026-12-01T10:30:00Z", "--from").unwrap(),
            "2026-12-01T10:30:00Z"
        );
        assert!(normalize_timestamp("yesterday", "--from").is_err());
    }

    #[test]
    fn langfuse_normalization_omits_raw_io_by_default_and_captures_spans_and_scores() {
        let raw = json!({
            "id": "tr-1",
            "timestamp": "2026-12-15T10:00:00Z",
            "name": "router",
            "sessionId": "sess-1",
            "userId": "u-1",
            "tags": ["prod"],
            "latency": 0.42,
            "totalCost": 0.0015,
            "input": {"prompt": "secret customer email"},
            "output": {"route": "fast"},
            "observations": [
                {
                    "type": "GENERATION",
                    "name": "pick-model",
                    "model": "qwen3-8b",
                    "level": "DEFAULT",
                    "latency": 0.12,
                    "usageDetails": {"input": 100, "output": 20, "total": 120},
                    "calculatedTotalCost": 0.0005,
                    "input": "secret",
                    "output": "fast"
                }
            ],
            "scores": [
                {"name": "user-feedback", "value": 1, "dataType": "BOOLEAN"},
                {"name": "corr", "stringValue": "standard", "dataType": "CORRECTION"}
            ]
        });

        let redacted = normalize_langfuse_trace(&raw, false);
        assert_eq!(redacted["record_type"], "trace");
        assert_eq!(redacted["source"], "langfuse");
        assert_eq!(redacted["scores"]["user-feedback"], 1);
        assert_eq!(redacted["metrics"]["latency_ms"], 420.0);
        assert_eq!(redacted["metrics"]["total_tokens"], 120);
        assert_eq!(redacted["spans"][0]["model"], "qwen3-8b");
        assert_eq!(redacted["io_summary"]["has_correction"], true);
        assert!(redacted.get("input").is_none());
        assert!(redacted.get("output").is_none());
        assert!(redacted.get("expected_output").is_none());
        assert!(redacted["spans"][0].get("input").is_none());

        let with_io = normalize_langfuse_trace(&raw, true);
        assert_eq!(with_io["input"]["prompt"], "secret customer email");
        assert_eq!(with_io["expected_output"], "standard");
        assert_eq!(with_io["spans"][0]["output"], "fast");
    }
}
