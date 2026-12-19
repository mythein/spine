//! `spine mcp`: thin stdio JSON-RPC 2.0 Model Context Protocol (MCP) server.
//!
//! Exposes strictly the Always-On `Project -> Experience` toolset (12 core tools)
//! with concise workflow `instructions`, safe local file uploads via presigned
//! storage URLs, stateful `decide`, and client-side zero-leak defense-in-depth.
//! Never writes logs or diagnostics to stdout.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use serde_json::{json, Map, Value};

use crate::commands::api_client;
use crate::config::Settings;
use crate::error::{CliError, Result};
use crate::http::{upload_agent, ApiClient};
use crate::opaque::{
    contains_forbidden, feedback_json_schema, sanitize_ask_experience,
    sanitize_experience_decision, sanitize_experience_status, sanitize_experience_summary,
    sanitize_experience_update_response, sanitize_project, validate_feedback,
    validate_mcp_local_file, validate_plain_filename, validate_session_id, EXPERIENCE_ACTIONS,
    MAX_INLINE_FILES, MAX_INLINE_FILE_BYTES, UPDATE_KINDS,
};

const PROTOCOL_VERSION: &str = "2024-11-05";

const SERVER_INSTRUCTIONS: &str = "Mythein is an always-on training companion organized as Projects -> Experiences. At the start of a project or optimization problem, call `list_projects` first and create a project with `create_project` if none matches. Create one `create_experience` per distinct decision or optimization problem, sharing a clear brief of the goal, constraints, and what has been tried so far. Whenever your coding session learns something new (an approach fails, a bottleneck shifts, requirements change, or new data appears), send a short update via `update_experience` so Mythein adapts and continues improving in the background. Training runs adaptively across rounds until the model outperforms the baseline and converges (or reaches its budget cap). While `stage` is `setting_up`, `updating`, or `training`, training is actively running in the background; poll `get_experience_status` and check `progress_percent`, `summary`, `started_at`, `updated_at`, and `training` (`round`, `step`, `episodes`, `episodes_per_sec`, `elapsed_seconds`, `phase`, `beats_baseline`, `best`, `points`, `events`) rather than assuming a stall, or answer `needs_input` questions. Once `serving.live` is true, query the live model with `decide` or `ask_experience` and report real results with `report_outcome`.";

pub fn run(settings: &Settings) -> Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    serve(stdin.lock(), stdout.lock(), settings)
}

fn serve<R: BufRead, W: Write>(reader: R, mut writer: W, settings: &Settings) -> Result<()> {
    for line in reader.lines() {
        let line =
            line.map_err(|e| CliError::with_details("Could not read stdin", e.to_string()))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(response) = handle_line(trimmed, settings) {
            let encoded = serde_json::to_string(&response)
                .map_err(|e| CliError::with_details("Failed to encode response", e.to_string()))?;
            if let Err(error) = writeln!(writer, "{encoded}") {
                if error.kind() == io::ErrorKind::BrokenPipe {
                    return Ok(());
                }
                return Err(CliError::with_details(
                    "Could not write stdout",
                    error.to_string(),
                ));
            }
            if let Err(error) = writer.flush() {
                if error.kind() == io::ErrorKind::BrokenPipe {
                    return Ok(());
                }
                return Err(CliError::with_details(
                    "Could not flush stdout",
                    error.to_string(),
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn handle_line(line: &str, settings: &Settings) -> Option<Value> {
    let request: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(error) => {
            return Some(rpc_error(
                Value::Null,
                -32700,
                format!("Parse error: {error}"),
            ));
        }
    };
    let Some(obj) = request.as_object() else {
        return Some(rpc_error(
            Value::Null,
            -32600,
            "Invalid Request: expected a JSON object".into(),
        ));
    };
    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return id.map(|id| rpc_error(id, -32600, "Invalid Request: missing method".into()));
    };
    let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));

    if method == "notifications/initialized" || id.is_none() {
        return None;
    }
    let id = id.unwrap();

    match method {
        "initialize" => Some(rpc_ok(
            id,
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {
                    "tools": {}
                },
                "serverInfo": {
                    "name": "spine",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "instructions": SERVER_INSTRUCTIONS
            }),
        )),
        "ping" => Some(rpc_ok(id, json!({}))),
        "tools/list" => Some(rpc_ok(id, json!({ "tools": tool_definitions() }))),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(rpc_error(
                    id,
                    -32602,
                    "Invalid params: missing tool name".into(),
                ));
            };
            let args = match params.get("arguments") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(map)) => map.clone(),
                Some(_) => {
                    return Some(rpc_error(
                        id,
                        -32602,
                        "Invalid params: arguments must be a JSON object".into(),
                    ));
                }
            };
            match dispatch_tool(name, &args, settings) {
                Ok(value) => Some(rpc_ok(id, tool_text_result(&value))),
                Err(error) => Some(rpc_ok(id, tool_error_result(&error))),
            }
        }
        other => Some(rpc_error(id, -32601, format!("Method not found: {other}"))),
    }
}

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn rpc_error(id: Value, code: i64, message: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

fn tool_text_result(value: &Value) -> Value {
    let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
    json!({
        "content": [{ "type": "text", "text": text }]
    })
}

fn strip_http_origin_suffix(details: &str) -> &str {
    let trimmed = details.trim();
    let Some(without_paren) = trimmed.strip_suffix(')') else {
        return trimmed;
    };
    let Some(idx) = without_paren.rfind(" (HTTP ") else {
        return trimmed;
    };
    let suffix = &without_paren[idx + " (HTTP ".len()..];
    let mut parts = suffix.split_whitespace();
    let status_ok = parts
        .next()
        .is_some_and(|s| s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()));
    let from_ok = parts.next() == Some("from");
    let method_ok = parts
        .next()
        .is_some_and(|m| !m.is_empty() && m.bytes().all(|b| b.is_ascii_uppercase()));
    let path_ok = parts.next().is_some_and(|p| p.starts_with('/'));
    if status_ok && from_ok && method_ok && path_ok && parts.next().is_none() {
        trimmed[..idx].trim_end()
    } else {
        trimmed
    }
}

fn tool_error_result(error: &CliError) -> Value {
    let safe_message = if contains_forbidden(&error.message) {
        "The request could not be completed.".to_string()
    } else {
        error.message.clone()
    };
    let safe_details = error
        .details
        .as_deref()
        .map(strip_http_origin_suffix)
        .filter(|d| !d.is_empty() && !contains_forbidden(d));
    let text = match safe_details {
        Some(details) => format!("{safe_message}: {details}"),
        None => safe_message,
    };
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": true
    })
}

fn reject_unknown_args(args: &Map<String, Value>, allowed: &[&str]) -> Result<()> {
    let mut unknown: Vec<&str> = args
        .keys()
        .map(String::as_str)
        .filter(|k| !allowed.contains(k))
        .collect();
    if !unknown.is_empty() {
        unknown.sort_unstable();
        return Err(CliError::new(format!(
            "Unsupported argument(s): {}.",
            unknown.join(", ")
        )));
    }
    Ok(())
}

fn req_str<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CliError::new(format!("Missing required string argument '{key}'.")))
}

fn opt_bool(args: &Map<String, Value>, key: &str) -> Result<Option<bool>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(CliError::new(format!("'{key}' must be a boolean."))),
    }
}

fn parse_budget_opt(args: &Map<String, Value>, key: &str, max_hours: f64) -> Result<Option<Value>> {
    match args.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(Value::Null)),
        Some(Value::String(s)) => Ok(Some(json!(super::experience::validate_budget_hours(
            s, key, max_hours
        )?))),
        Some(Value::Number(n)) => {
            let raw = n.to_string();
            Ok(Some(json!(super::experience::validate_budget_hours(
                &raw, key, max_hours
            )?)))
        }
        Some(_) => Err(CliError::new(format!(
            "'{key}' must be a positive number or null."
        ))),
    }
}

struct StagedLocalFile {
    path: PathBuf,
    name: String,
    kind: &'static str,
    size: u64,
}

fn parse_local_files(args: &Map<String, Value>) -> Result<Vec<StagedLocalFile>> {
    let Some(val) = args.get("files").filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let Some(items) = val.as_array() else {
        return Err(CliError::new("'files' must be an array of file objects."));
    };
    if items.len() > 50 {
        return Err(CliError::new("At most 50 files can be uploaded per call."));
    }
    let mut staged = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            return Err(CliError::new(
                "Each entry in 'files' must be an object with 'path'.",
            ));
        };
        reject_unknown_args(obj, &["path", "kind", "name"])?;
        let raw_path = req_str(obj, "path")?;
        let kind = match obj.get("kind").and_then(Value::as_str) {
            None | Some("data") => "data",
            Some("context") => "context",
            Some(_) => return Err(CliError::new("File 'kind' must be 'data' or 'context'.")),
        };
        let override_name = match obj.get("name") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.as_str()),
            Some(_) => return Err(CliError::new("File 'name' must be a string.")),
        };
        let (canonical, clean_name, size) = validate_mcp_local_file(raw_path, override_name)?;
        staged.push(StagedLocalFile {
            path: canonical,
            name: clean_name,
            kind,
            size,
        });
    }
    Ok(staged)
}

fn parse_inline_files(args: &Map<String, Value>) -> Result<Option<Value>> {
    let Some(val) = args.get("inline_files").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let Some(items) = val.as_array() else {
        return Err(CliError::new("'inline_files' must be an array."));
    };
    if items.len() > MAX_INLINE_FILES {
        return Err(CliError::new(format!(
            "At most {MAX_INLINE_FILES} inline files are allowed per call."
        )));
    }
    let mut cleaned = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            return Err(CliError::new("Each inline file must be an object."));
        };
        reject_unknown_args(obj, &["name", "kind", "content", "content_type"])?;
        let name = validate_plain_filename(req_str(obj, "name")?, "inline_files.name")?;
        let kind = match obj.get("kind").and_then(Value::as_str) {
            None | Some("context") => "context",
            Some("data") => "data",
            Some(_) => {
                return Err(CliError::new(
                    "inline_files.kind must be 'data' or 'context'.",
                ))
            }
        };
        let content = obj
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| CliError::new("inline_files.content must be a non-empty string."))?;
        let byte_len = content.len();
        if byte_len == 0 || byte_len > MAX_INLINE_FILE_BYTES {
            return Err(CliError::new(format!(
                "inline_files.content must be between 1 and {MAX_INLINE_FILE_BYTES} bytes."
            )));
        }
        let mut entry = json!({
            "name": name,
            "kind": kind,
            "content": content,
        });
        if let Some(ct) = obj.get("content_type").and_then(Value::as_str) {
            entry["content_type"] = json!(ct);
        }
        cleaned.push(entry);
    }
    if cleaned.is_empty() {
        Ok(None)
    } else {
        Ok(Some(Value::Array(cleaned)))
    }
}

fn dispatch_tool(name: &str, args: &Map<String, Value>, settings: &Settings) -> Result<Value> {
    let known = matches!(
        name,
        "list_projects"
            | "create_project"
            | "get_project"
            | "update_project"
            | "create_experience"
            | "list_experiences"
            | "get_experience_status"
            | "update_experience"
            | "set_experience_state"
            | "decide"
            | "ask_experience"
            | "report_outcome"
    );
    if !known {
        return Err(CliError::new(format!("Unknown tool: {name}")));
    }
    let client = api_client(settings)?;
    match name {
        "list_projects" => tool_list_projects(&client, args),
        "create_project" => tool_create_project(&client, args),
        "get_project" => tool_get_project(&client, args),
        "update_project" => tool_update_project(&client, args),
        "create_experience" => tool_create_experience(&client, args),
        "list_experiences" => tool_list_experiences(&client, args),
        "get_experience_status" => tool_get_experience_status(&client, args),
        "update_experience" => tool_update_experience(&client, args),
        "set_experience_state" => tool_set_experience_state(&client, args),
        "decide" => tool_decide(&client, args),
        "ask_experience" => tool_ask_experience(&client, args),
        "report_outcome" => tool_report_outcome(&client, args),
        _ => unreachable!(),
    }
}

fn tool_list_projects(client: &ApiClient, args: &Map<String, Value>) -> Result<Value> {
    reject_unknown_args(args, &["include_archived"])?;
    let include_archived = opt_bool(args, "include_archived")?.unwrap_or(false);
    let query: Vec<(&str, &str)> = if include_archived {
        vec![("include_archived", "true")]
    } else {
        vec![]
    };
    let resp = client.get_json(&["v1", "projects"], &query)?;
    let projects: Vec<Value> = resp
        .get("projects")
        .and_then(Value::as_array)
        .map(|items| items.iter().map(sanitize_project).collect())
        .unwrap_or_default();
    Ok(json!({ "projects": projects }))
}

fn tool_create_project(client: &ApiClient, args: &Map<String, Value>) -> Result<Value> {
    reject_unknown_args(args, &["name", "summary", "context", "slug"])?;
    let name = super::project::validate_single_line(req_str(args, "name")?, "name", 100)?;
    let summary = super::project::validate_non_blank(req_str(args, "summary")?, "summary", 2000)?;
    let mut body = Map::new();
    body.insert("name".into(), json!(name));
    body.insert("summary".into(), json!(summary));
    if let Some(ctx) = args.get("context").filter(|v| !v.is_null()) {
        let raw = ctx
            .as_str()
            .ok_or_else(|| CliError::new("'context' must be a string."))?;
        body.insert(
            "context".into(),
            json!(super::project::validate_non_blank(raw, "context", 20_000)?),
        );
    }
    if let Some(slug) = args.get("slug").filter(|v| !v.is_null()) {
        let raw = slug
            .as_str()
            .ok_or_else(|| CliError::new("'slug' must be a string."))?;
        body.insert(
            "slug".into(),
            json!(super::project::validate_slug(raw, "slug")?),
        );
    }
    let created = client.send_json("POST", &["v1", "projects"], Some(&Value::Object(body)))?;
    Ok(sanitize_project(&created))
}

fn tool_get_project(client: &ApiClient, args: &Map<String, Value>) -> Result<Value> {
    reject_unknown_args(args, &["project_id", "include_archived"])?;
    let project_id = req_str(args, "project_id")?;
    let include_archived = opt_bool(args, "include_archived")?.unwrap_or(false);
    let query: Vec<(&str, &str)> = if include_archived {
        vec![("include_archived", "true")]
    } else {
        vec![]
    };
    let resp = client.get_json(&["v1", "projects", project_id], &query)?;
    Ok(sanitize_project(&resp))
}

fn tool_update_project(client: &ApiClient, args: &Map<String, Value>) -> Result<Value> {
    reject_unknown_args(
        args,
        &["project_id", "name", "summary", "context", "status"],
    )?;
    let project_id = req_str(args, "project_id")?;
    let mut body = Map::new();
    if let Some(v) = args.get("name") {
        let raw = v
            .as_str()
            .ok_or_else(|| CliError::new("'name' must be a non-empty string."))?;
        body.insert(
            "name".into(),
            json!(super::project::validate_single_line(raw, "name", 100)?),
        );
    }
    if let Some(v) = args.get("summary") {
        let raw = v
            .as_str()
            .ok_or_else(|| CliError::new("'summary' must be a non-empty string."))?;
        body.insert(
            "summary".into(),
            json!(super::project::validate_non_blank(raw, "summary", 2000)?),
        );
    }
    if let Some(v) = args.get("context") {
        if v.is_null() {
            body.insert("context".into(), Value::Null);
        } else {
            let raw = v
                .as_str()
                .ok_or_else(|| CliError::new("'context' must be a string or null."))?;
            body.insert(
                "context".into(),
                json!(super::project::validate_non_blank(raw, "context", 20_000)?),
            );
        }
    }
    if let Some(st) = args.get("status") {
        let s = st
            .as_str()
            .filter(|s| matches!(*s, "active" | "archived"))
            .ok_or_else(|| CliError::new("'status' must be 'active' or 'archived'."))?;
        body.insert("status".into(), json!(s));
    }
    if body.is_empty() {
        return Err(CliError::new("Provide at least one field to update."));
    }
    let updated = client.send_json(
        "PATCH",
        &["v1", "projects", project_id],
        Some(&Value::Object(body)),
    )?;
    Ok(sanitize_project(&updated))
}

fn tool_create_experience(client: &ApiClient, args: &Map<String, Value>) -> Result<Value> {
    reject_unknown_args(
        args,
        &[
            "project_id",
            "name",
            "brief",
            "success_criteria",
            "current_method",
            "constraints",
            "files",
            "inline_files",
            "auto_serve",
            "auto_resume_on_update",
            "budget_cap_gpu_hours",
            "default_run_gpu_hours",
            "idle_sleep_hours",
            "start",
        ],
    )?;
    let project_id = req_str(args, "project_id")?;
    let brief = super::project::validate_non_blank(req_str(args, "brief")?, "brief", 4000)?;
    let staged_files = parse_local_files(args)?;
    let inline_files = parse_inline_files(args)?;
    let want_start = opt_bool(args, "start")?.unwrap_or(true);
    let defer_start = want_start && !staged_files.is_empty();

    let mut body = Map::new();
    body.insert("project_id".into(), json!(project_id));
    body.insert("brief".into(), json!(brief));
    if let Some(v) = args.get("name").filter(|v| !v.is_null()) {
        let raw = v
            .as_str()
            .ok_or_else(|| CliError::new("'name' must be a string."))?;
        body.insert(
            "name".into(),
            json!(super::project::validate_single_line(raw, "name", 100)?),
        );
    }
    for key in ["success_criteria", "current_method", "constraints"] {
        if let Some(v) = args.get(key).filter(|v| !v.is_null()) {
            let raw = v
                .as_str()
                .ok_or_else(|| CliError::new(format!("'{key}' must be a string.")))?;
            body.insert(
                key.into(),
                json!(super::project::validate_non_blank(raw, key, 4000)?),
            );
        }
    }
    if let Some(v) = opt_bool(args, "auto_serve")? {
        body.insert("auto_serve".into(), json!(v));
    }
    if let Some(v) = opt_bool(args, "auto_resume_on_update")? {
        body.insert("auto_resume_on_update".into(), json!(v));
    }
    if let Some(v) = parse_budget_opt(args, "budget_cap_gpu_hours", 100_000.0)? {
        body.insert("budget_cap_gpu_hours".into(), v);
    }
    if let Some(v) = parse_budget_opt(args, "default_run_gpu_hours", 1000.0)? {
        if v.is_null() {
            return Err(CliError::new(
                "'default_run_gpu_hours' must be a positive number.",
            ));
        }
        body.insert("default_run_gpu_hours".into(), v);
    }
    if let Some(v) = args.get("idle_sleep_hours") {
        if v.is_null() {
            body.insert("idle_sleep_hours".into(), Value::Null);
        } else if let Some(n) = v.as_u64().filter(|n| (1..=8760).contains(n)) {
            body.insert("idle_sleep_hours".into(), json!(n));
        } else {
            return Err(CliError::new(
                "'idle_sleep_hours' must be an integer between 1 and 8760, or null.",
            ));
        }
    }
    if let Some(inlines) = inline_files {
        body.insert("inline_files".into(), inlines);
    }
    if !want_start || defer_start {
        body.insert("start".into(), json!(false));
    }

    let created = sanitize_experience_status(&client.send_json(
        "POST",
        &["v1", "experiences"],
        Some(&Value::Object(body)),
    )?);
    let exp_id = created
        .get("experience_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    if staged_files.is_empty() {
        return Ok(created);
    }

    let agent = upload_agent();
    let mut uploaded = Vec::with_capacity(staged_files.len());
    for f in &staged_files {
        uploaded.push(super::experience::upload_experience_file(
            client, &agent, &exp_id, &f.path, &f.name, f.kind, f.size,
        )?);
    }

    let mut final_status = if defer_start {
        sanitize_experience_status(&client.send_json(
            "POST",
            &["v1", "experiences", &exp_id, "state"],
            Some(&json!({ "action": "resume" })),
        )?)
    } else {
        sanitize_experience_status(
            &client.get_json(&["v1", "experiences", &exp_id, "status"], &[])?,
        )
    };
    if let Some(obj) = final_status.as_object_mut() {
        obj.insert("files".into(), Value::Array(uploaded));
    }
    Ok(final_status)
}

fn tool_list_experiences(client: &ApiClient, args: &Map<String, Value>) -> Result<Value> {
    reject_unknown_args(args, &["project_id", "include_archived"])?;
    let project_owned = match args.get("project_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(_) => return Err(CliError::new("'project_id' must be a non-empty string.")),
    };
    let include_archived = opt_bool(args, "include_archived")?.unwrap_or(false);
    let mut query: Vec<(&str, &str)> = Vec::new();
    if let Some(p) = project_owned.as_deref() {
        query.push(("project_id", p));
    }
    if include_archived {
        query.push(("include_archived", "true"));
    }
    let resp = client.get_json(&["v1", "experiences"], &query)?;
    let experiences: Vec<Value> = resp
        .get("experiences")
        .and_then(Value::as_array)
        .map(|items| items.iter().map(sanitize_experience_summary).collect())
        .unwrap_or_default();
    Ok(json!({ "experiences": experiences }))
}

fn tool_get_experience_status(client: &ApiClient, args: &Map<String, Value>) -> Result<Value> {
    reject_unknown_args(args, &["experience_id"])?;
    let experience_id = req_str(args, "experience_id")?;
    let raw = client.get_json(&["v1", "experiences", experience_id, "status"], &[])?;
    Ok(sanitize_experience_status(&raw))
}

fn tool_update_experience(client: &ApiClient, args: &Map<String, Value>) -> Result<Value> {
    reject_unknown_args(
        args,
        &[
            "experience_id",
            "message",
            "kind",
            "files",
            "inline_files",
            "resume",
        ],
    )?;
    let experience_id = req_str(args, "experience_id")?;
    let message = super::project::validate_non_blank(req_str(args, "message")?, "message", 8000)?;
    let kind =
        match args.get("kind") {
            None | Some(Value::Null) => "progress",
            Some(Value::String(k)) if UPDATE_KINDS.contains(&k.as_str()) => k.as_str(),
            Some(_) => return Err(CliError::new(
                "'kind' must be one of: progress, blocker, goal_change, answer, feedback, data.",
            )),
        };
    let resume = opt_bool(args, "resume")?.unwrap_or(true);
    let staged_files = parse_local_files(args)?;
    let inline_files = parse_inline_files(args)?;

    let mut uploaded = Vec::with_capacity(staged_files.len());
    let mut file_ids = Vec::with_capacity(staged_files.len());
    if !staged_files.is_empty() {
        let agent = upload_agent();
        for f in &staged_files {
            let rec = super::experience::upload_experience_file(
                client,
                &agent,
                experience_id,
                &f.path,
                &f.name,
                f.kind,
                f.size,
            )?;
            if let Some(fid) = rec.get("file_id").and_then(Value::as_str) {
                file_ids.push(json!(fid));
            }
            uploaded.push(rec);
        }
    }

    let mut body = Map::new();
    body.insert("message".into(), json!(message));
    body.insert("kind".into(), json!(kind));
    if !file_ids.is_empty() {
        body.insert("file_ids".into(), Value::Array(file_ids));
    }
    if let Some(inlines) = inline_files {
        body.insert("inline_files".into(), inlines);
    }
    if !resume {
        body.insert("resume".into(), json!(false));
    }

    let mut resp = sanitize_experience_update_response(&client.send_json(
        "POST",
        &["v1", "experiences", experience_id, "updates"],
        Some(&Value::Object(body)),
    )?);
    if !uploaded.is_empty() {
        if let Some(arr) = resp.get_mut("files_uploaded").and_then(Value::as_array_mut) {
            let mut merged = uploaded;
            merged.append(arr);
            *arr = merged;
        }
    }
    Ok(resp)
}

fn tool_set_experience_state(client: &ApiClient, args: &Map<String, Value>) -> Result<Value> {
    reject_unknown_args(
        args,
        &[
            "experience_id",
            "action",
            "auto_serve",
            "auto_resume_on_update",
            "budget_cap_gpu_hours",
            "default_run_gpu_hours",
            "idle_sleep_hours",
        ],
    )?;
    let experience_id = req_str(args, "experience_id")?;
    let mut body = Map::new();
    if let Some(v) = args.get("action").filter(|v| !v.is_null()) {
        let action = v
            .as_str()
            .filter(|a| EXPERIENCE_ACTIONS.contains(a))
            .ok_or_else(|| {
                CliError::new(
                    "'action' must be one of: pause, resume, archive, unarchive, serve, stop_serving.",
                )
            })?;
        body.insert("action".into(), json!(action));
    }
    if let Some(v) = opt_bool(args, "auto_serve")? {
        body.insert("auto_serve".into(), json!(v));
    }
    if let Some(v) = opt_bool(args, "auto_resume_on_update")? {
        body.insert("auto_resume_on_update".into(), json!(v));
    }
    if let Some(v) = parse_budget_opt(args, "budget_cap_gpu_hours", 100_000.0)? {
        body.insert("budget_cap_gpu_hours".into(), v);
    }
    if let Some(v) = parse_budget_opt(args, "default_run_gpu_hours", 1000.0)? {
        if v.is_null() {
            return Err(CliError::new(
                "'default_run_gpu_hours' must be a positive number.",
            ));
        }
        body.insert("default_run_gpu_hours".into(), v);
    }
    if let Some(v) = args.get("idle_sleep_hours") {
        if v.is_null() {
            body.insert("idle_sleep_hours".into(), Value::Null);
        } else if let Some(n) = v.as_u64().filter(|n| (1..=8760).contains(n)) {
            body.insert("idle_sleep_hours".into(), json!(n));
        } else {
            return Err(CliError::new(
                "'idle_sleep_hours' must be an integer between 1 and 8760, or null.",
            ));
        }
    }
    if body.is_empty() {
        return Err(CliError::new(
            "Provide an 'action' or at least one state setting to change.",
        ));
    }
    let raw = client.send_json(
        "POST",
        &["v1", "experiences", experience_id, "state"],
        Some(&Value::Object(body)),
    )?;
    Ok(sanitize_experience_status(&raw))
}

fn tool_decide(client: &ApiClient, args: &Map<String, Value>) -> Result<Value> {
    reject_unknown_args(
        args,
        &[
            "experience_id",
            "state",
            "session_id",
            "reset_session",
            "feedback",
            "taken",
            "effort",
        ],
    )?;
    let experience_id = req_str(args, "experience_id")?;
    let state = match args.get("state") {
        Some(Value::Object(obj)) => Value::Object(obj.clone()),
        _ => {
            return Err(CliError::new(
                "Missing or invalid required JSON object argument 'state'.",
            ))
        }
    };
    let mut body = Map::new();
    body.insert("state".into(), state);
    if let Some(taken) = args.get("taken").filter(|v| !v.is_null()) {
        body.insert("taken".into(), taken.clone());
    }
    if let Some(effort_val) = args.get("effort").filter(|v| !v.is_null()) {
        let Some(effort) = effort_val.as_str() else {
            return Err(CliError::new(
                "'effort' must be 'fast', 'standard', or 'deep'.",
            ));
        };
        match effort {
            "standard" => {}
            "fast" | "deep" => {
                body.insert("effort".into(), json!(effort));
            }
            _ => {
                return Err(CliError::new(
                    "'effort' must be 'fast', 'standard', or 'deep'.",
                ))
            }
        }
    }
    let session_id = match args.get("session_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => Some(validate_session_id(raw, "session_id")?),
        Some(_) => return Err(CliError::new("'session_id' must be a string.")),
    };
    let reset_session = opt_bool(args, "reset_session")?.unwrap_or(false);
    if reset_session && session_id.is_none() {
        return Err(CliError::new("'reset_session' requires 'session_id'."));
    }
    if let Some(sid) = session_id {
        body.insert("session_id".into(), json!(sid));
    }
    if reset_session {
        body.insert("reset_session".into(), json!(true));
    }
    if let Some(fb) = args.get("feedback").filter(|v| !v.is_null()) {
        body.insert("feedback".into(), validate_feedback(fb, "feedback")?);
    }
    let raw = client.send_json(
        "POST",
        &["v1", "experiences", experience_id, "decide"],
        Some(&Value::Object(body)),
    )?;
    Ok(sanitize_experience_decision(&raw))
}

fn tool_ask_experience(client: &ApiClient, args: &Map<String, Value>) -> Result<Value> {
    reject_unknown_args(args, &["experience_id", "question"])?;
    let experience_id = req_str(args, "experience_id")?;
    let question =
        super::project::validate_non_blank(req_str(args, "question")?, "question", 8000)?;
    let raw = client.send_json_slow(
        "POST",
        &["v1", "experiences", experience_id, "ask"],
        Some(&json!({ "question": question })),
    )?;
    Ok(sanitize_ask_experience(&raw))
}

fn tool_report_outcome(client: &ApiClient, args: &Map<String, Value>) -> Result<Value> {
    reject_unknown_args(args, &["decision_id", "reward", "outcome"])?;
    let decision_id = req_str(args, "decision_id")?;
    let reward = args.get("reward").filter(|v| !v.is_null());
    let outcome = args.get("outcome").filter(|v| !v.is_null());
    if reward.is_none() && outcome.is_none() {
        return Err(CliError::new(
            "Provide 'reward', 'outcome', or both when reporting an outcome.",
        ));
    }
    let mut body = Map::new();
    body.insert("decision_id".into(), json!(decision_id));
    if let Some(r) = reward {
        if r.is_boolean() || !r.as_f64().is_some_and(f64::is_finite) {
            return Err(CliError::new("'reward' must be a finite number."));
        }
        body.insert("reward".into(), json!(r.as_f64().unwrap()));
    }
    if let Some(o) = outcome {
        body.insert("outcome".into(), o.clone());
    }
    let raw = client.send_json("POST", &["v1", "outcomes"], Some(&Value::Object(body)))?;
    let mut clean = json!({
        "decision_id": raw.get("decision_id").and_then(Value::as_str).unwrap_or(decision_id),
        "recorded": true,
    });
    if let Some(r) = raw.get("reward").filter(|v| v.is_number()) {
        clean["reward"] = r.clone();
    }
    if let Some(ts) = raw.get("recorded_at").and_then(Value::as_str) {
        clean["recorded_at"] = json!(ts);
    }
    Ok(clean)
}

fn files_schema() -> Value {
    json!({
        "type": "array",
        "maxItems": 50,
        "description": "Optional local files to upload directly to storage (never sent through context).",
        "items": {
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Local file path." },
                "kind": { "type": "string", "enum": ["data", "context"], "description": "data (default) or context." },
                "name": { "type": "string", "description": "Optional plain filename override." }
            },
            "required": ["path"],
            "additionalProperties": false
        }
    })
}

fn inline_files_schema() -> Value {
    json!({
        "type": "array",
        "maxItems": MAX_INLINE_FILES,
        "description": "Optional small inline Markdown/CSV/JSON notes (max 5 files, 256 KiB each).",
        "items": {
            "type": "object",
            "properties": {
                "name": { "type": "string", "description": "Plain filename (e.g. notes.md)." },
                "kind": { "type": "string", "enum": ["data", "context"] },
                "content": { "type": "string", "description": "UTF-8 file content (1..262144 bytes)." },
                "content_type": { "type": "string" }
            },
            "required": ["name", "content"],
            "additionalProperties": false
        }
    })
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "list_projects",
            "description": "Discover existing Mythein Projects before creating duplicates.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "include_archived": { "type": "boolean", "description": "Include archived projects (default false)." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "create_project",
            "description": "Create a persistent Project holding shared context across Experiences.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Short project name (1..100 chars)." },
                    "summary": { "type": "string", "description": "Concise project summary (1..2000 chars)." },
                    "context": { "type": "string", "description": "Durable shared background context (up to 20000 chars)." },
                    "slug": { "type": "string", "description": "Optional URL/CLI slug (derived from name when omitted)." }
                },
                "required": ["name", "summary"],
                "additionalProperties": false
            }
        },
        {
            "name": "get_project",
            "description": "Read a Project's saved context and all Experiences inside it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project UUID or slug." },
                    "include_archived": { "type": "boolean", "description": "Include archived experiences (default false)." }
                },
                "required": ["project_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "update_project",
            "description": "Update a Project's name, summary, persistent context, or active/archived status.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project UUID or slug." },
                    "name": { "type": "string" },
                    "summary": { "type": "string" },
                    "context": { "type": ["string", "null"] },
                    "status": { "type": "string", "enum": ["active", "archived"] }
                },
                "required": ["project_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "create_experience",
            "description": "Create and launch a persistent Always-On Experience inside a Project with an onboarding brief and optional local or inline files. Starts training immediately by default and auto-serves winning models.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project UUID or slug." },
                    "name": { "type": "string", "description": "Short Experience name (optional; derived from brief when omitted)." },
                    "brief": { "type": "string", "description": "Clear brief of the decision/optimization goal and what has been tried (1..4000 chars)." },
                    "success_criteria": { "type": "string", "description": "How better decisions are judged." },
                    "current_method": { "type": "string", "description": "Current baseline or heuristic approach." },
                    "constraints": { "type": "string", "description": "Hard limits every decision must respect." },
                    "files": files_schema(),
                    "inline_files": inline_files_schema(),
                    "auto_serve": { "type": "boolean", "description": "Automatically serve winning models (default true)." },
                    "auto_resume_on_update": { "type": "boolean", "description": "Automatically resume training on updates (default true)." },
                    "budget_cap_gpu_hours": { "type": ["number", "null"], "description": "Cumulative GPU-hour guardrail (default 10.0)." },
                    "default_run_gpu_hours": { "type": "number", "description": "Per-round GPU-hour slice (default 1.0)." },
                    "idle_sleep_hours": { "type": ["integer", "null"], "minimum": 1, "maximum": 8760, "description": "Idle auto-sleep hours (default 24; null disables)." },
                    "start": { "type": "boolean", "description": "Start training immediately (default true)." }
                },
                "required": ["project_id", "brief"],
                "additionalProperties": false
            }
        },
        {
            "name": "list_experiences",
            "description": "List Experiences across your organization or inside one Project with live stage, progress_percent, plain-language summary, and serving status.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Optional Project UUID or slug filter." },
                    "include_archived": { "type": "boolean", "description": "Include archived experiences (default false)." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "get_experience_status",
            "description": "Poll an Experience's live status: stage (setting_up, updating, or training means training is actively running), progress_percent, plain-language summary, started_at/updated_at, live training telemetry (round, step, episodes, episodes_per_sec, elapsed_seconds, phase, beats_baseline, best score, evaluation points, recent events, learned takeaways), clarifying questions (when stage is needs_input), live serving state, budget, and input/output schemas.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "experience_id": { "type": "string", "description": "Experience UUID." }
                },
                "required": ["experience_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "update_experience",
            "description": "Send a progress note, blocker, goal change, answer to clarifying questions, or new files to an Experience — like briefing a teammate. Mythein adjusts automatically and resumes training from where it left off.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "experience_id": { "type": "string", "description": "Experience UUID." },
                    "message": { "type": "string", "description": "Progress update, blocker, discovery, or answer (1..8000 chars)." },
                    "kind": {
                        "type": "string",
                        "enum": ["progress", "blocker", "goal_change", "answer", "feedback", "data"],
                        "description": "Update kind (default 'progress'; use 'answer' when replying to needs_input questions)."
                    },
                    "files": files_schema(),
                    "inline_files": inline_files_schema(),
                    "resume": { "type": "boolean", "description": "Whether to trigger/coalesce background training (default true)." }
                },
                "required": ["experience_id", "message"],
                "additionalProperties": false
            }
        },
        {
            "name": "set_experience_state",
            "description": "Pause or resume training, archive or restore an Experience, toggle auto_serve, adjust budget caps or idle sleep, or manually start/stop live serving.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "experience_id": { "type": "string", "description": "Experience UUID." },
                    "action": {
                        "type": "string",
                        "enum": ["pause", "resume", "archive", "unarchive", "serve", "stop_serving"]
                    },
                    "auto_serve": { "type": "boolean" },
                    "auto_resume_on_update": { "type": "boolean" },
                    "budget_cap_gpu_hours": { "type": ["number", "null"] },
                    "default_run_gpu_hours": { "type": "number" },
                    "idle_sleep_hours": { "type": ["integer", "null"], "minimum": 1, "maximum": 8760 }
                },
                "required": ["experience_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "decide",
            "description": "Query an Experience's live served model for a structured decision matching its input_schema. Supports stateful multi-step sessions and feedback when serving.supports_sessions is true.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "experience_id": { "type": "string", "description": "Experience UUID." },
                    "state": { "type": "object", "description": "State JSON object matching interface.input_schema." },
                    "session_id": { "type": "string", "description": "Optional stateful session identifier (1..64 ASCII chars)." },
                    "reset_session": { "type": "boolean", "description": "Reset session state before deciding (requires session_id)." },
                    "feedback": feedback_json_schema(),
                    "taken": { "description": "Optional action taken by your current system for agreement tracking." },
                    "effort": { "type": "string", "enum": ["fast", "standard", "deep"] }
                },
                "required": ["experience_id", "state"],
                "additionalProperties": false
            }
        },
        {
            "name": "ask_experience",
            "description": "Ask an Experience's live served model a question in plain language.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "experience_id": { "type": "string", "description": "Experience UUID." },
                    "question": { "type": "string", "description": "Plain-language question." }
                },
                "required": ["experience_id", "question"],
                "additionalProperties": false
            }
        },
        {
            "name": "report_outcome",
            "description": "Report the realized reward or outcome for a prior decision_id to fuel continuous learning.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "decision_id": { "type": "string", "description": "decision_id returned by decide." },
                    "reward": { "type": "number" },
                    "outcome": { "description": "Any JSON describing what happened." }
                },
                "required": ["decision_id"],
                "additionalProperties": false
            }
        }
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_initialize_and_tools_list_expose_only_clean_project_experience_surface() {
        let settings = Settings::from_lookup(|_| None, None);
        let init = handle_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            &settings,
        )
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert_eq!(init["result"]["serverInfo"]["name"], "spine");
        let instructions = init["result"]["instructions"].as_str().unwrap();
        assert!(instructions.contains("Projects -> Experiences"));
        assert!(instructions.contains("update_experience"));
        assert!(instructions.contains("get_experience_status"));
        assert!(!contains_forbidden(instructions));

        let list = handle_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            &settings,
        )
        .unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 12);
        let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(
            names,
            vec![
                "list_projects",
                "create_project",
                "get_project",
                "update_project",
                "create_experience",
                "list_experiences",
                "get_experience_status",
                "update_experience",
                "set_experience_state",
                "decide",
                "ask_experience",
                "report_outcome",
            ]
        );
        // Zero-leak: no legacy tools, no PR/GitHub tools, and no capability schema anywhere.
        let raw_defs = serde_json::to_string(&list["result"]["tools"]).unwrap();
        for forbidden in [
            "capabilities",
            "resolved_capabilities",
            "experience_runtime",
            "entity_transformer",
            "create_task",
            "start_run",
            "list_models",
            "bundle_version",
            "open_experience_pr",
            "github_repo",
        ] {
            assert!(
                !raw_defs.contains(forbidden),
                "tool definitions must not mention '{forbidden}'"
            );
        }
    }

    #[test]
    fn notifications_emit_no_output_and_unknown_methods_return_jsonrpc_error() {
        let settings = Settings::from_lookup(|_| None, None);
        assert!(handle_line(
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            &settings
        )
        .is_none());
        let err = handle_line(
            r#"{"jsonrpc":"2.0","id":9,"method":"unknown/method"}"#,
            &settings,
        )
        .unwrap();
        assert_eq!(err["error"]["code"], -32601);

        let unknown_tool = handle_line(
            r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"create_task","arguments":{"goal":"x"}}}"#,
            &settings,
        )
        .unwrap();
        assert_eq!(unknown_tool["result"]["isError"], true);
    }

    #[test]
    fn tool_error_result_keeps_safe_api_details_and_drops_http_suffix_and_leaks() {
        use crate::http::ApiError;

        let safe_err: CliError = ApiError::Status {
            status: 422,
            detail: Some("That name is already in use.".into()),
            method: "POST",
            path: "/v1/experiences".into(),
        }
        .into();
        let res = tool_error_result(&safe_err);
        let text = res["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("That name is already in use."), "{text}");
        assert!(!text.contains("/v1/experiences"), "{text}");

        let leaky_err: CliError = ApiError::Status {
            status: 422,
            detail: Some("Cannot read /etc/passwd".into()),
            method: "POST",
            path: "/v1/experiences".into(),
        }
        .into();
        let res = tool_error_result(&leaky_err);
        let text = res["content"][0]["text"].as_str().unwrap();
        assert!(!text.contains("/etc/passwd"), "{text}");
        assert!(!text.contains("/v1/experiences"), "{text}");
    }
}
