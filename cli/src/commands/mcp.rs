//! `spine mcp`: thin stdio JSON-RPC 2.0 Model Context Protocol (MCP) server.
//!
//! Exposes strictly the Always-On `Project -> Experience` toolset (12 core tools)
//! with plain-language workflow `instructions`, a `next_step` on every experience
//! status and update result, safe local file uploads via presigned storage URLs,
//! stateful `decide`, and client-side zero-leak defense-in-depth.
//! Never writes logs or diagnostics to stdout.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use serde_json::{json, Map, Value};

use crate::commands::api_client;
use crate::config::Settings;
use crate::error::{CliError, Result};
use crate::http::{upload_agent, ApiClient};
use crate::opaque::{
    contains_forbidden, feedback_json_schema, is_unsupported, sanitize_ask_experience,
    sanitize_experience_decision, sanitize_experience_status, sanitize_experience_summary,
    sanitize_experience_update_response, sanitize_project, validate_feedback,
    validate_mcp_local_file, validate_plain_filename, validate_session_id, EXPERIENCE_ACTIONS,
    MAX_EXPERIENCE_FILES, MAX_INLINE_FILES, MAX_INLINE_FILE_BYTES, UPDATE_KINDS,
};

const PROTOCOL_VERSION: &str = "2024-11-05";

const SERVER_INSTRUCTIONS: &str = r#"Spine by Cerebellar is an always-on training learner: an AI system that keeps learning the user's projects and experiences, and gets better with every update and result it receives.

A project holds the background of one area of the user's work. An experience is one goal inside a project: Spine builds environments from what the user describes and shares, learns in them, and keeps improving in the background. Each experience has a stable code name (code_name, such as M-v13-moonwalk-exp-midi-tr-3fa9c2), and so does its model (serving.model_code_name); mention them next to the experience's own name. Spine is a general learner: welcome whatever the user does again and again and wants to get better at (operations, planning, pricing, scheduling, agents, research, games), when the result can be checked: late or on time, cost, tests passed. One-off work (a website, a logo, a text, an app, one bug fix, a sum) does not belong in Spine: do it directly.

How to work with Spine:
1. Call list_projects and reuse a matching project, or create one with create_project.
2. Start one experience per goal with create_experience. A short brief in the user's words is enough to begin. Spine learns faster with success_criteria (how a better result is told apart), current_method (what the user does today), constraints, and any data, examples or documents attached as files. Ask the user only for what you do not already know.
3. Results about an experience include next_step: read it and follow it. While Spine is learning, nothing is needed from you; check get_experience_status every few minutes and keep the user informed with its summary. If Spine has questions, answer them with update_experience (kind "answer").
4. Whenever something changes or you learn something new (new data, a changed goal, a blocker, feedback), send it with update_experience; Spine continues from where it is. Do not start a second experience for the same goal.
5. When serving.live is true, the experience is live and high-performance: call decide with a state that follows interface.input_schema, or ask_experience for plain-language questions. Report how each result turned out with report_outcome so it keeps improving."#;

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

/// What Claude does with a use case that does not belong in Spine.
const UNSUPPORTED_STEP: &str = "Spine does not take this on. Tell the user so, and do the work directly if you can. Do not send it again in other words.";

fn tool_error_result(error: &CliError) -> Value {
    if is_unsupported(&error.message) {
        return json!({
            "content": [{ "type": "text", "text": format!(
                "{} Nothing was created. {UNSUPPORTED_STEP}",
                error.message.trim()
            ) }],
            "isError": true
        });
    }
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
    if items.len() > MAX_EXPERIENCE_FILES {
        return Err(CliError::new(format!(
            "At most {MAX_EXPERIENCE_FILES} files can be uploaded per call."
        )));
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
        return Ok(present_status(created));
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
    Ok(present_status(final_status))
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
    Ok(present_status(sanitize_experience_status(&raw)))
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
    Ok(present_update(resp))
}

fn tool_set_experience_state(client: &ApiClient, args: &Map<String, Value>) -> Result<Value> {
    reject_unknown_args(
        args,
        &[
            "experience_id",
            "action",
            "auto_serve",
            "auto_resume_on_update",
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
    Ok(present_status(sanitize_experience_status(&raw)))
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

/// Claude-facing view of an experience status: keeps the public fields, leaves out the learning
/// telemetry, and adds `next_step`, a plain sentence or two on what to do now.
fn present_status(mut status: Value) -> Value {
    if let Some(obj) = status.as_object_mut() {
        obj.remove("training");
        let step = next_step_for_status(obj);
        obj.insert("next_step".into(), json!(step));
    }
    status
}

/// Claude-facing view of an update receipt, with `next_step`.
fn present_update(mut resp: Value) -> Value {
    if let Some(obj) = resp.as_object_mut() {
        let step = next_step_for_update(obj);
        obj.insert("next_step".into(), json!(step));
    }
    resp
}

fn flag(obj: &Map<String, Value>, outer: &str, key: &str) -> bool {
    obj.get(outer)
        .and_then(|o| o.get(key))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn how_to_use(obj: &Map<String, Value>) -> String {
    let has_input_schema = obj
        .get("interface")
        .and_then(|i| i.get("input_schema"))
        .is_some_and(Value::is_object);
    let mut text = if has_input_schema {
        String::from(
            "Call decide with a state that follows interface.input_schema to get its answer",
        )
    } else {
        String::from("Call decide with the current situation as state to get its answer")
    };
    text.push_str(
        ", then report how it turned out with report_outcome, using the decision_id it returns, so it keeps improving.",
    );
    if flag(obj, "serving", "supports_sessions") {
        text.push_str(" For work over several steps, keep one session_id per run.");
    }
    if flag(obj, "serving", "supports_chat") {
        text.push_str(" Use ask_experience for questions in plain words.");
    }
    text
}

fn next_step_for_status(obj: &Map<String, Value>) -> String {
    let stage = obj.get("stage").and_then(Value::as_str).unwrap_or("idle");
    let serving_status = obj
        .get("serving")
        .and_then(|s| s.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("off");
    let live = flag(obj, "serving", "live");
    let learning = matches!(stage, "setting_up" | "training" | "updating");

    if stage == "archived" {
        return "This experience is archived. To use it again, call set_experience_state with action \"unarchive\".".into();
    }
    if stage == "needs_input" {
        let n = obj
            .get("questions")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let what = if n == 1 { "a question" } else { "questions" };
        return format!(
            "Spine has {what} for the user (see questions). Answer from what the user has already told you, or ask the user, then send the answers with update_experience, kind \"answer\", giving each answer with its question id. Spine continues as soon as it has them."
        );
    }
    if live {
        let lead = if learning {
            "Live now, and Spine keeps learning in the background."
        } else {
            "Live and ready to use."
        };
        return format!("{lead} {}", how_to_use(obj));
    }
    if flag(obj, "budget", "cap_reached") {
        return "Paused: this experience has reached its usage limit. Tell the user; they can raise the limit, or resume it with set_experience_state (action \"resume\").".into();
    }
    match stage {
        "paused" => {
            return "Paused. When the user wants Spine to continue, call set_experience_state with action \"resume\".".into();
        }
        "error"
            if obj
                .get("summary")
                .and_then(Value::as_str)
                .is_some_and(is_unsupported) =>
        {
            return UNSUPPORTED_STEP.into();
        }
        "error" => {
            return "Learning stopped unexpectedly. Tell the user, then send anything new with update_experience, or call set_experience_state with action \"resume\" to try again.".into();
        }
        "idle" => {
            return "Created but not started yet. Call set_experience_state with action \"resume\" to start.".into();
        }
        _ => {}
    }
    if serving_status == "starting" {
        return "Going live now. Check get_experience_status again in a minute.".into();
    }
    if learning {
        if let Some(pos) = obj.get("queue_position").and_then(Value::as_u64) {
            return format!(
                "Waiting for its turn to start learning (number {pos} in line). Nothing is needed from you; check get_experience_status again in a few minutes."
            );
        }
        return "Spine is learning. Nothing is needed from you now. Check get_experience_status again in a few minutes and share its summary with the user. If you learn anything new about the goal, send it with update_experience.".into();
    }
    // stage == "ready" and not live
    let verdict = obj
        .get("improvement")
        .and_then(|i| i.get("verdict"))
        .and_then(Value::as_str);
    let auto_serve = obj
        .get("auto_serve")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    match verdict {
        Some("improved") if auto_serve => {
            "It does better than the user's current method and is going live. Check get_experience_status again in a minute.".into()
        }
        Some("improved") => {
            "It does better than the user's current method. Ask the user whether to make it live, then call set_experience_state with action \"serve\".".into()
        }
        Some("no_measurable_gain") | Some("inconclusive") => {
            "It has not yet done clearly better than the user's current method. More context helps most: ask the user for data, examples, or a clearer way to tell a better result from a worse one, and send it with update_experience.".into()
        }
        _ => "Ready. To make it live, call set_experience_state with action \"serve\".".into(),
    }
}

fn next_step_for_update(obj: &Map<String, Value>) -> String {
    match obj.get("resume_action").and_then(Value::as_str) {
        Some("queued") | Some("coalesced") => {
            "Spine received the update and is learning from it now. Check get_experience_status in a few minutes."
        }
        Some("scheduled_after_current") => {
            "Spine received the update and will learn from it as soon as its current learning finishes. Check get_experience_status later."
        }
        Some("queued_when_slot_free") => {
            "Spine received the update and will start learning from it as soon as there is room. Nothing else is needed."
        }
        Some("budget_capped") => {
            "The update is saved, but this experience has reached its usage limit and is paused. Tell the user; they can raise the limit, or resume it with set_experience_state (action \"resume\")."
        }
        Some("recorded_only") => {
            "The update is saved. Spine will use it the next time it learns; call set_experience_state with action \"resume\" to continue now."
        }
        _ => "The update is saved. Check get_experience_status for what happens next.",
    }
    .into()
}

fn files_schema() -> Value {
    json!({
        "type": "array",
        "maxItems": 50,
        "description": "Optional files from this computer for Spine to learn from: data, examples or documents. They are uploaded straight to Spine, not pasted into the conversation.",
        "items": {
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Path of the file on this computer." },
                "kind": { "type": "string", "enum": ["data", "context"], "description": "`data` (default): material Spine learns from, such as records, logs or examples. `context`: background reading, such as specs or notes." },
                "name": { "type": "string", "description": "Optional file name to show instead of the original one." }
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
        "description": "Optional short notes written out in full: Markdown, CSV or JSON, at most 5 files of 256 KiB each.",
        "items": {
            "type": "object",
            "properties": {
                "name": { "type": "string", "description": "File name, for example notes.md." },
                "kind": { "type": "string", "enum": ["data", "context"], "description": "`data` (default) or `context`, as for files." },
                "content": { "type": "string", "description": "The text of the file (UTF-8, 1 to 262144 bytes)." },
                "content_type": { "type": "string", "description": "Optional media type, for example text/csv." }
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
            "description": "List the user's Spine projects. Call this first and reuse a matching project instead of creating a duplicate.",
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
            "description": "Create a project: the home for one area of the user's work, such as a product, a team or a system. Its summary and context are shared with every experience inside it, so put lasting background here.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Short project name (1 to 100 characters)." },
                    "summary": { "type": "string", "description": "What this area of work is about, in a few sentences (1 to 2000 characters)." },
                    "context": { "type": "string", "description": "Optional lasting background that every experience in the project should know (up to 20000 characters)." },
                    "slug": { "type": "string", "description": "Optional short id for the project (made from the name when omitted)." }
                },
                "required": ["name", "summary"],
                "additionalProperties": false
            }
        },
        {
            "name": "get_project",
            "description": "Read a project's shared background and every experience inside it, with each one's code name, stage and summary.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project id or slug." },
                    "include_archived": { "type": "boolean", "description": "Include archived experiences (default false)." }
                },
                "required": ["project_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "update_project",
            "description": "Change a project's name, summary or shared background as the user's work changes, or archive or restore it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project id or slug." },
                    "name": { "type": "string", "description": "New name." },
                    "summary": { "type": "string", "description": "New summary." },
                    "context": { "type": ["string", "null"], "description": "New shared background, or null to clear it." },
                    "status": { "type": "string", "enum": ["active", "archived"], "description": "`archived` to put the project away, `active` to bring it back." }
                },
                "required": ["project_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "create_experience",
            "description": "Start a new experience: one goal inside a project that Spine learns and keeps improving. It is for something done again and again whose result can be checked, not for one-off work such as a website, a text or a single fix. Write the brief in the user's words; add success_criteria, current_method and constraints when you know them, and attach any data, examples or documents as files. Spine starts learning right away and makes the experience live once it does better than the user's current method. The result carries the experience's stable code name (code_name). Read next_step in the result.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project id or slug." },
                    "name": { "type": "string", "description": "Short name (optional; made from the brief when omitted)." },
                    "brief": { "type": "string", "description": "The goal in the user's words: what they want to get better at, and what has been tried so far (1 to 4000 characters)." },
                    "success_criteria": { "type": "string", "description": "How to tell a better result from a worse one, for example lower cost, fewer late orders or more tests passed." },
                    "current_method": { "type": "string", "description": "What the user does today, so Spine can show when it does better." },
                    "constraints": { "type": "string", "description": "Hard limits every answer must respect." },
                    "files": files_schema(),
                    "inline_files": inline_files_schema(),
                    "auto_serve": { "type": "boolean", "description": "Make the experience live automatically once it does better than the current method (default true)." },
                    "auto_resume_on_update": { "type": "boolean", "description": "Keep learning automatically when an update arrives (default true)." },
                    "idle_sleep_hours": { "type": ["integer", "null"], "minimum": 1, "maximum": 8760, "description": "Hours without activity before the experience goes to sleep (default 24; null keeps it awake)." },
                    "start": { "type": "boolean", "description": "Start learning right away (default true)." }
                },
                "required": ["project_id", "brief"],
                "additionalProperties": false
            }
        },
        {
            "name": "list_experiences",
            "description": "List experiences, across the user's organization or inside one project, with each one's code name (code_name), stage, progress, plain-language summary and whether it is live.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Optional project id or slug, to list only that project." },
                    "include_archived": { "type": "boolean", "description": "Include archived experiences (default false)." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "get_experience_status",
            "description": "Check one experience. Returns its stable code name (code_name), the code name of its model (serving.model_code_name, when it has one), stage, progress, a plain-language summary, any questions Spine has for the user, whether it is live and how to use it (serving, interface), and next_step: what to do now. Stages setting_up, updating and training mean Spine is learning; needs_input means it is waiting for answers.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "experience_id": { "type": "string", "description": "Experience id." }
                },
                "required": ["experience_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "update_experience",
            "description": "Tell an experience something new, as you would brief a teammate: progress, a blocker, a changed goal, feedback, new data or files, or answers to its questions. Spine takes it into account and continues from where it is. Use this instead of starting a second experience for the same goal. Read next_step in the result.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "experience_id": { "type": "string", "description": "Experience id." },
                    "message": { "type": "string", "description": "What changed or what you learned, in plain words (1 to 8000 characters). When answering questions, give each answer with its question id, for example q1." },
                    "kind": {
                        "type": "string",
                        "enum": ["progress", "blocker", "goal_change", "answer", "feedback", "data"],
                        "description": "`progress` (default), `blocker`, `goal_change`, `feedback`, `data`, or `answer` when replying to the experience's questions."
                    },
                    "files": files_schema(),
                    "inline_files": inline_files_schema(),
                    "resume": { "type": "boolean", "description": "Keep learning after this update (default true)." }
                },
                "required": ["experience_id", "message"],
                "additionalProperties": false
            }
        },
        {
            "name": "set_experience_state",
            "description": "Pause or resume learning, archive or restore an experience, make it live (serve) or take it offline (stop_serving), and change whether it goes live automatically, keeps learning on updates, or how long it waits idle before sleeping. Read next_step in the result.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "experience_id": { "type": "string", "description": "Experience id." },
                    "action": {
                        "type": "string",
                        "enum": ["pause", "resume", "archive", "unarchive", "serve", "stop_serving"],
                        "description": "`pause` or `resume` learning, `archive` or `unarchive` the experience, `serve` to make it live, `stop_serving` to take it offline."
                    },
                    "auto_serve": { "type": "boolean", "description": "Make it live automatically once it does better than the current method." },
                    "auto_resume_on_update": { "type": "boolean", "description": "Keep learning automatically when an update arrives." },
                    "idle_sleep_hours": { "type": ["integer", "null"], "minimum": 1, "maximum": 8760, "description": "Hours without activity before it goes to sleep (null keeps it awake)." }
                },
                "required": ["experience_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "decide",
            "description": "Use a live experience: send the current situation as state, following interface.input_schema from get_experience_status, and get its answer in real time (action, shaped by interface.output_schema). Keep the returned decision_id and report how it turned out with report_outcome. For work that spans several steps, use one session_id per run when serving.supports_sessions is true.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "experience_id": { "type": "string", "description": "Experience id." },
                    "state": { "type": "object", "description": "The current situation, as a JSON object that follows interface.input_schema." },
                    "session_id": { "type": "string", "description": "Optional. Use the same id for every step of one multi-step run so the experience remembers the earlier steps (1 to 64 ASCII characters)." },
                    "reset_session": { "type": "boolean", "description": "Start the session over before answering (needs session_id)." },
                    "feedback": feedback_json_schema(),
                    "taken": { "description": "Optional: what the user's current system did, or would do, in this same situation. The answer then says whether Spine agrees (agrees_with_taken), so the user can compare." },
                    "effort": { "type": "string", "enum": ["fast", "standard", "deep"], "description": "Optional. `fast` answers as quickly as possible; `deep` lets the experience look further ahead before answering, where it can, and takes a little longer; `standard` is the default." }
                },
                "required": ["experience_id", "state"],
                "additionalProperties": false
            }
        },
        {
            "name": "ask_experience",
            "description": "Ask a live experience a question in plain language, for example why it would act a certain way or what it has learned about the user's goal. For answers the user's system acts on, use decide.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "experience_id": { "type": "string", "description": "Experience id." },
                    "question": { "type": "string", "description": "The question, in plain words." }
                },
                "required": ["experience_id", "question"],
                "additionalProperties": false
            }
        },
        {
            "name": "report_outcome",
            "description": "Tell Spine how a result from decide turned out, using its decision_id: a reward (a number, higher is better), an outcome (anything that describes what happened), or both. Every report helps the experience keep improving.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "decision_id": { "type": "string", "description": "The decision_id that decide returned." },
                    "reward": { "type": "number", "description": "How good the result was; higher is better." },
                    "outcome": { "description": "Any JSON that describes what happened." }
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
    use crate::opaque::UNSUPPORTED;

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
        assert!(instructions.starts_with("Spine by Cerebellar is an always-on training learner"));
        assert!(instructions.contains("environments"));
        assert!(instructions.contains("next_step"));
        assert!(instructions.contains("update_experience"));
        assert!(instructions.contains("get_experience_status"));
        assert!(!contains_forbidden(instructions));
        // Kept short enough that clients which cap server instructions show all of it.
        assert!(
            instructions.chars().count() <= 2200,
            "{}",
            instructions.chars().count()
        );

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

    #[test]
    fn a_use_case_that_does_not_belong_reads_as_an_answer_and_not_as_a_failure() {
        use crate::http::ApiError;

        for said in UNSUPPORTED {
            let error: CliError = ApiError::Status {
                status: 422,
                detail: Some(said.into()),
                method: "POST",
                path: "/v1/experiences".into(),
            }
            .into();
            assert_eq!(error.message, said);
            assert_eq!(error.details.as_deref(), Some("Nothing was created."));
            let res = tool_error_result(&error);
            assert_eq!(res["isError"], true);
            let text = res["content"][0]["text"].as_str().unwrap();
            assert!(text.starts_with(said), "{text}");
            assert!(text.contains("Do not send it again"), "{text}");
            assert!(!text.contains("rejected the input"), "{text}");
            assert_plain_messaging(text, "unsupported");
        }
    }

    /// Words the product does not use when it talks to people or to Claude: no talk of the
    /// learning method, the infrastructure, training internals or "decisions".
    fn assert_plain_messaging(text: &str, label: &str) {
        let lower = text
            .to_lowercase()
            .replace("always-on training learner", "")
            .replace("setting_up, updating and training", "");
        for word in lower.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
            for banned in [
                "rl",
                "reinforcement",
                "simulator",
                "simulation",
                "baseline",
                "episode",
                "episodes",
                "round",
                "rounds",
                "telemetry",
                "training",
                "decision",
                "decisions",
                "policy",
                "reward_model",
            ] {
                assert_ne!(word, banned, "{label} must not say '{banned}': {text}");
            }
        }
        for phrase in ["small model", "language model", "llm"] {
            assert!(
                !lower.contains(phrase),
                "{label} must not say '{phrase}': {text}"
            );
        }
        assert!(
            !contains_forbidden(text),
            "{label} has an internal term: {text}"
        );
    }

    fn status_fixture(extra: Value) -> Map<String, Value> {
        let mut base = json!({
            "experience_id": "11111111-1111-4111-8111-111111111111",
            "stage": "training",
            "progress_percent": 40,
            "summary": "Learning in progress.",
            "serving": { "live": false, "status": "off", "supports_sessions": false, "supports_chat": false },
            "interface": Value::Null,
            "questions": [],
            "budget": { "cap_reached": false },
            "auto_serve": true,
            "improvement": Value::Null,
        });
        let obj = base.as_object_mut().unwrap();
        for (k, v) in extra.as_object().unwrap() {
            obj.insert(k.clone(), v.clone());
        }
        obj.clone()
    }

    #[test]
    fn instructions_and_tool_definitions_follow_plain_messaging() {
        assert_plain_messaging(SERVER_INSTRUCTIONS, "instructions");
        for tool in tool_definitions().as_array().unwrap() {
            let name = tool["name"].as_str().unwrap();
            assert!(
                tool["description"].as_str().is_some_and(|d| !d.is_empty()),
                "{name} has no description"
            );
            let raw = serde_json::to_string(tool).unwrap();
            // `decide` and `decision_id` are the public API names and stay as they are.
            let prose = raw
                .replace("decision_id", "id")
                .replace("\"decide\"", "\"use\"");
            assert_plain_messaging(&prose, name);
            // Every input field says what it is for.
            for (field, schema) in tool["inputSchema"]["properties"].as_object().unwrap() {
                assert!(
                    schema.get("description").and_then(Value::as_str).is_some(),
                    "{name}.{field} has no description"
                );
            }
        }
    }

    #[test]
    fn present_status_adds_next_step_and_leaves_out_learning_telemetry() {
        let cases: Vec<(Value, &str)> = vec![
            (json!({}), "Spine is learning. Nothing is needed"),
            (
                json!({ "stage": "setting_up", "queue_position": 3 }),
                "number 3 in line",
            ),
            (
                json!({ "stage": "needs_input", "questions": [{ "id": "q1", "question": "Which orders count as late?" }] }),
                "kind \"answer\"",
            ),
            (
                json!({
                    "stage": "ready",
                    "serving": { "live": true, "status": "live", "supports_sessions": true, "supports_chat": true },
                    "interface": { "input_schema": { "type": "object" }, "output_schema": { "type": "object" } }
                }),
                "interface.input_schema",
            ),
            (
                json!({ "serving": { "live": true, "status": "live" } }),
                "Live now, and Spine keeps learning",
            ),
            (
                json!({ "stage": "ready", "auto_serve": false, "improvement": { "verdict": "improved" } }),
                "Ask the user whether to make it live",
            ),
            (
                json!({ "stage": "ready", "improvement": { "verdict": "improved" } }),
                "is going live",
            ),
            (
                json!({ "stage": "ready", "improvement": { "verdict": "no_measurable_gain" } }),
                "More context helps most",
            ),
            (
                json!({ "stage": "ready", "serving": { "live": false, "status": "starting" } }),
                "Going live now",
            ),
            (
                json!({ "stage": "paused", "budget": { "cap_reached": true } }),
                "usage limit",
            ),
            (json!({ "stage": "paused" }), "action \"resume\""),
            (json!({ "stage": "error" }), "Learning stopped unexpectedly"),
            (
                json!({ "stage": "error", "summary": UNSUPPORTED[1] }),
                "Do not send it again",
            ),
            (json!({ "stage": "idle" }), "not started yet"),
            (json!({ "stage": "archived" }), "\"unarchive\""),
        ];
        for (extra, expected) in cases {
            let mut obj = status_fixture(extra.clone());
            obj.insert(
                "training".into(),
                json!({ "round": 2, "episodes": 512, "beats_baseline": true }),
            );
            let shown = present_status(Value::Object(obj));
            let step = shown["next_step"].as_str().unwrap();
            assert!(step.contains(expected), "{extra}: {step}");
            assert!(
                shown.get("training").is_none(),
                "{extra}: telemetry must be left out"
            );
            assert_eq!(shown["progress_percent"], 40);
            let prose = step.replace("decision_id", "id").replace("decide", "use");
            assert_plain_messaging(&prose, "next_step");
        }
        // Live with sessions and chat names both.
        let live = present_status(Value::Object(status_fixture(json!({
            "stage": "ready",
            "serving": { "live": true, "status": "live", "supports_sessions": true, "supports_chat": true }
        }))));
        let step = live["next_step"].as_str().unwrap();
        assert!(
            step.contains("session_id")
                && step.contains("ask_experience")
                && step.contains("report_outcome"),
            "{step}"
        );
    }

    #[test]
    fn present_update_adds_next_step_for_every_resume_action() {
        for (action, expected) in [
            ("queued", "learning from it now"),
            ("coalesced", "learning from it now"),
            ("scheduled_after_current", "current learning finishes"),
            ("queued_when_slot_free", "as soon as there is room"),
            ("budget_capped", "usage limit"),
            ("recorded_only", "next time it learns"),
        ] {
            let shown = present_update(
                json!({ "stage": "training", "summary": "x", "resume_action": action }),
            );
            let step = shown["next_step"].as_str().unwrap();
            assert!(step.contains(expected), "{action}: {step}");
            assert_plain_messaging(step, "update next_step");
        }
        let shown = present_update(json!({ "stage": "ready", "summary": "x" }));
        assert!(shown["next_step"].as_str().unwrap().contains("saved"));
    }
}
