//! `spine experience` (`spine exp`) and top-level `spine decide`, `spine ask`, `spine outcome`.
//!
//! Always-On Experiences train continuously in the background, accept conversational
//! updates and files, expose strictly opaque zero-leak status, and auto-serve winning
//! models with zero-downtime rollover.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::cli::{
    ExperienceCommand, ExperienceFileKind, ExperienceImportCommand, ExperienceUpdateKind,
};
use crate::commands::api_client;
use crate::config::Settings;
use crate::error::{CliError, Result};
use crate::http::{decode, parse_upload_url, upload_agent, ApiClient, ApiError};
use crate::imports::{
    self, HuggingFaceOptions, ImportSource, ImportTarget, LangSmithOptions, LangfuseOptions,
    ScoreThreshold, DEFAULT_HF_HOST, DEFAULT_LANGFUSE_HOST, DEFAULT_LANGSMITH_HOST,
};
use crate::opaque::{
    json_document, sanitize_ask_experience, sanitize_experience_decision, sanitize_experience_file,
    sanitize_experience_status, sanitize_experience_summary, sanitize_experience_update_item,
    sanitize_experience_update_response, stage_label, validate_feedback, validate_plain_filename,
    validate_session_id, MAX_EXPERIENCE_FILES, MCP_MAX_LOCAL_FILE_BYTES,
};
use crate::output::{
    cell, eyebrow, format_size, format_time, note, object_rows, out, print_json, show, status_chip,
    Format, TableView,
};
use crate::tui::{
    fmt_compact_count, fmt_duration_compact, fmt_latency_ms, fmt_rate, fmt_score, fmt_signed,
    plain_stage_rail, TrainingMetrics,
};

pub fn run(command: ExperienceCommand, format: Format, settings: &Settings) -> Result<()> {
    if let ExperienceCommand::Import(import_cmd) = command {
        return import(*import_cmd, format, settings);
    }
    let client = api_client(settings)?;
    match command {
        ExperienceCommand::List {
            project,
            include_archived,
        } => list(&client, project.as_deref(), include_archived, format),
        ExperienceCommand::Create {
            name,
            name_flag,
            project,
            brief,
            brief_file,
            success_criteria,
            current_method,
            constraints,
            files,
            context_files,
            no_auto_serve,
            no_auto_resume,
            budget_cap,
            run_budget,
            idle_sleep_hours,
            no_start,
        } => {
            let project_id = super::project::resolve_project_ref(project.as_deref())?;
            let brief_text =
                super::project::resolve_text_or_file(brief, brief_file, "--brief", 4000)?
                    .ok_or_else(|| {
                        CliError::with_details(
                            "An experience needs a brief",
                            "Pass --brief \"...\" or --brief-file <FILE>.",
                        )
                    })?;
            let final_name = match name.or(name_flag) {
                Some(raw) => Some(super::project::validate_single_line(&raw, "name", 100)?),
                None => None,
            };

            // Validate all local files before creating anything on the server.
            let mut staged: Vec<(PathBuf, &str, String, u64)> = Vec::new();
            for path in &files {
                let (name, size) = check_cli_local_file(path)?;
                staged.push((path.clone(), "data", name, size));
            }
            for path in &context_files {
                let (name, size) = check_cli_local_file(path)?;
                staged.push((path.clone(), "context", name, size));
            }
            if staged.len() > MAX_EXPERIENCE_FILES {
                return Err(CliError::new(format!(
                    "At most {MAX_EXPERIENCE_FILES} files can be attached to an experience."
                )));
            }

            let want_start = !no_start;
            let defer_start = want_start && !staged.is_empty();

            let mut body = Map::new();
            body.insert("project_id".into(), json!(project_id));
            if let Some(n) = final_name {
                body.insert("name".into(), json!(n));
            }
            body.insert("brief".into(), json!(brief_text));
            if let Some(v) = success_criteria {
                body.insert(
                    "success_criteria".into(),
                    json!(super::project::validate_non_blank(
                        &v,
                        "--success-criteria",
                        4000
                    )?),
                );
            }
            if let Some(v) = current_method {
                body.insert(
                    "current_method".into(),
                    json!(super::project::validate_non_blank(
                        &v,
                        "--current-method",
                        4000
                    )?),
                );
            }
            if let Some(v) = constraints {
                body.insert(
                    "constraints".into(),
                    json!(super::project::validate_non_blank(
                        &v,
                        "--constraints",
                        4000
                    )?),
                );
            }
            if no_auto_serve {
                body.insert("auto_serve".into(), json!(false));
            }
            if no_auto_resume {
                body.insert("auto_resume_on_update".into(), json!(false));
            }
            if let Some(cap) = budget_cap {
                body.insert(
                    "budget_cap_gpu_hours".into(),
                    json!(validate_budget_hours(&cap, "--budget-cap", 100_000.0)?),
                );
            }
            if let Some(slice) = run_budget {
                body.insert(
                    "default_run_gpu_hours".into(),
                    json!(validate_budget_hours(&slice, "--run-budget", 1000.0)?),
                );
            }
            if let Some(hours) = idle_sleep_hours {
                body.insert("idle_sleep_hours".into(), json!(hours));
            }
            if !want_start || defer_start {
                body.insert("start".into(), json!(false));
            }

            let created = sanitize_experience_status(&client.send_json(
                "POST",
                &["v1", "experiences"],
                Some(&Value::Object(body)),
            )?);
            let exp_id = cell(created.get("experience_id"), "");

            if staged.is_empty() {
                show_status(&created, format);
                return Ok(());
            }

            let agent = upload_agent();
            for (path, kind, file_name, size) in &staged {
                if format == Format::Table {
                    note(format!(
                        "Uploading {file_name} ({}) as {kind}...",
                        format_size(*size)
                    ));
                }
                if let Err(mut err) =
                    upload_experience_file(&client, &agent, &exp_id, path, file_name, kind, *size)
                {
                    let hint = format!(
                        "Experience {exp_id} was created in idle state. Upload remaining files with \
                         'spine experience upload {exp_id} <FILE>' and start it with 'spine experience resume {exp_id}'."
                    );
                    err.details = Some(match err.details {
                        Some(d) => format!("{d}\n{hint}"),
                        None => hint,
                    });
                    return Err(err);
                }
            }

            let final_status = if defer_start {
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
            show_status(&final_status, format);
            Ok(())
        }
        ExperienceCommand::Status {
            experience_id,
            watch,
            interval,
        } => {
            if watch {
                watch_status(&client, &experience_id, interval, format)
            } else {
                let status = sanitize_experience_status(
                    &client.get_json(&["v1", "experiences", &experience_id, "status"], &[])?,
                );
                show_status(&status, format);
                Ok(())
            }
        }
        ExperienceCommand::Update {
            experience_id,
            message,
            message_flag,
            message_file,
            kind,
            files,
            context_files,
            no_resume,
        } => {
            let text = super::project::resolve_text_or_file(
                message.or(message_flag),
                message_file,
                "message",
                8000,
            )?
            .ok_or_else(|| {
                CliError::with_details(
                    "An update needs a message",
                    "Pass the update message as an argument, --message \"...\", or --message-file <FILE>.",
                )
            })?;

            let mut staged: Vec<(PathBuf, &str, String, u64)> = Vec::new();
            for path in &files {
                let (name, size) = check_cli_local_file(path)?;
                staged.push((path.clone(), "data", name, size));
            }
            for path in &context_files {
                let (name, size) = check_cli_local_file(path)?;
                staged.push((path.clone(), "context", name, size));
            }
            if staged.len() > MAX_EXPERIENCE_FILES {
                return Err(CliError::new(format!(
                    "At most {MAX_EXPERIENCE_FILES} files can be attached to an experience."
                )));
            }
            if staged.len() > MAX_EXPERIENCE_FILES {
                return Err(CliError::new(format!(
                    "At most {MAX_EXPERIENCE_FILES} files can be attached to a single update."
                )));
            }

            let mut uploaded_records = Vec::new();
            let mut file_ids = Vec::new();
            if !staged.is_empty() {
                let agent = upload_agent();
                for (path, fkind, file_name, size) in &staged {
                    if format == Format::Table {
                        note(format!(
                            "Uploading {file_name} ({}) as {fkind}...",
                            format_size(*size)
                        ));
                    }
                    let rec = upload_experience_file(
                        &client,
                        &agent,
                        &experience_id,
                        path,
                        file_name,
                        fkind,
                        *size,
                    )?;
                    if let Some(fid) = rec.get("file_id").and_then(Value::as_str) {
                        file_ids.push(json!(fid));
                    }
                    uploaded_records.push(rec);
                }
            }

            let mut body = Map::new();
            body.insert("message".into(), json!(text));
            body.insert("kind".into(), json!(update_kind_str(kind)));
            if !file_ids.is_empty() {
                body.insert("file_ids".into(), Value::Array(file_ids));
            }
            if no_resume {
                body.insert("resume".into(), json!(false));
            }
            let mut resp = sanitize_experience_update_response(&client.send_json(
                "POST",
                &["v1", "experiences", &experience_id, "updates"],
                Some(&Value::Object(body)),
            )?);
            if !uploaded_records.is_empty() {
                if let Some(arr) = resp.get_mut("files_uploaded").and_then(Value::as_array_mut) {
                    let mut merged = uploaded_records;
                    merged.append(arr);
                    *arr = merged;
                }
            }
            show_update_response(&resp, format);
            Ok(())
        }
        ExperienceCommand::History {
            experience_id,
            limit,
        } => {
            let limit_s = limit.to_string();
            let raw = client.get_json(
                &["v1", "experiences", &experience_id, "updates"],
                &[("limit", limit_s.as_str())],
            )?;
            let updates: Vec<Value> = raw
                .get("updates")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().map(sanitize_experience_update_item).collect())
                .unwrap_or_default();
            if format == Format::Json {
                print_json(&json!({
                    "experience_id": experience_id,
                    "updates": updates,
                }));
                return Ok(());
            }
            let mut table = TableView::new(&["#", "Kind", "Files", "Message", "At"]).titled(
                match updates.len() {
                    0 => "No updates recorded yet.".to_string(),
                    n => format!("{n} update(s)"),
                },
            );
            for item in &updates {
                let files = item
                    .get("file_ids")
                    .and_then(Value::as_array)
                    .map(Vec::len)
                    .unwrap_or(0);
                table.row([
                    cell(item.get("seq"), ""),
                    cell(item.get("kind"), ""),
                    files.to_string(),
                    cell(item.get("message"), ""),
                    format_time(&cell(item.get("created_at"), "")),
                ]);
            }
            table.print();
            Ok(())
        }
        ExperienceCommand::Files { experience_id } => {
            let raw = client.get_json(&["v1", "experiences", &experience_id, "files"], &[])?;
            let files: Vec<Value> = raw
                .get("files")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().map(sanitize_experience_file).collect())
                .unwrap_or_default();
            if format == Format::Json {
                print_json(&json!({ "files": files }));
                return Ok(());
            }
            let mut table =
                TableView::new(&["File ID", "Kind", "Name", "Size", "Status", "Uploaded"]).titled(
                    match files.len() {
                        0 => format!(
                    "No files yet. Upload with 'spine experience upload {experience_id} <FILE>'"
                ),
                        n => format!("{n} file(s)"),
                    },
                );
            for f in &files {
                table.row([
                    cell(f.get("file_id"), ""),
                    cell(f.get("kind"), ""),
                    cell(f.get("name"), ""),
                    f.get("size_bytes")
                        .and_then(Value::as_u64)
                        .map(format_size)
                        .unwrap_or_default(),
                    cell(f.get("status"), ""),
                    format_time(&cell(f.get("uploaded_at").or(f.get("created_at")), "")),
                ]);
            }
            table.print();
            Ok(())
        }
        ExperienceCommand::Upload {
            experience_id,
            files,
            kind,
        } => {
            let kind_str = file_kind_str(kind);
            let mut staged = Vec::with_capacity(files.len());
            for path in &files {
                let (name, size) = check_cli_local_file(path)?;
                staged.push((path, name, size));
            }
            let agent = upload_agent();
            let mut uploaded = Vec::with_capacity(staged.len());
            for (path, name, size) in staged {
                if format == Format::Table {
                    note(format!(
                        "Uploading {name} ({}) as {kind_str}...",
                        format_size(size)
                    ));
                }
                uploaded.push(upload_experience_file(
                    &client,
                    &agent,
                    &experience_id,
                    path,
                    &name,
                    kind_str,
                    size,
                )?);
            }
            match format {
                Format::Json => print_json(&json!({ "files": uploaded })),
                Format::Table => out(format!(
                    "Uploaded {} file(s) to experience {experience_id}.",
                    uploaded.len()
                )),
            }
            Ok(())
        }
        ExperienceCommand::RemoveFile {
            experience_id,
            file,
            kind,
        } => {
            let raw = client.get_json(&["v1", "experiences", &experience_id, "files"], &[])?;
            let files: Vec<Value> = raw
                .get("files")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().map(sanitize_experience_file).collect())
                .unwrap_or_default();
            let wanted_kind = kind.map(file_kind_str);
            let found = files.iter().find(|item| {
                let id_match = item.get("file_id").and_then(Value::as_str) == Some(file.as_str());
                let name_match = item.get("name").and_then(Value::as_str) == Some(file.as_str())
                    && wanted_kind
                        .is_none_or(|k| item.get("kind").and_then(Value::as_str) == Some(k));
                id_match || name_match
            });
            let Some(record) = found else {
                return Err(CliError::with_details(
                    format!("No file '{file}' found on experience {experience_id}"),
                    format!("See files with 'spine experience files {experience_id}'."),
                ));
            };
            let file_id = cell(record.get("file_id"), "");
            client.send(
                "DELETE",
                &["v1", "experiences", &experience_id, "files", &file_id],
                None,
            )?;
            match format {
                Format::Json => print_json(&json!({
                    "removed": file_id,
                    "name": record.get("name"),
                })),
                Format::Table => out(format!(
                    "Removed '{}' from experience {experience_id}.",
                    cell(record.get("name"), &file_id)
                )),
            }
            Ok(())
        }
        ExperienceCommand::Pause { experience_id } => post_state(
            &client,
            &experience_id,
            json!({ "action": "pause" }),
            format,
        ),
        ExperienceCommand::Resume {
            experience_id,
            budget_cap,
        } => {
            let mut body = Map::new();
            body.insert("action".into(), json!("resume"));
            if let Some(cap) = budget_cap {
                body.insert(
                    "budget_cap_gpu_hours".into(),
                    json!(validate_budget_hours(&cap, "--budget-cap", 100_000.0)?),
                );
            }
            post_state(&client, &experience_id, Value::Object(body), format)
        }
        ExperienceCommand::Archive { experience_id } => post_state(
            &client,
            &experience_id,
            json!({ "action": "archive" }),
            format,
        ),
        ExperienceCommand::Unarchive { experience_id } => post_state(
            &client,
            &experience_id,
            json!({ "action": "unarchive" }),
            format,
        ),
        ExperienceCommand::Serve { experience_id } => post_state(
            &client,
            &experience_id,
            json!({ "action": "serve" }),
            format,
        ),
        ExperienceCommand::StopServing { experience_id } => post_state(
            &client,
            &experience_id,
            json!({ "action": "stop_serving" }),
            format,
        ),
        ExperienceCommand::State {
            experience_id,
            action,
            auto_serve,
            auto_resume,
            budget_cap,
            clear_budget_cap,
            run_budget,
            idle_sleep_hours,
            disable_idle_sleep,
        } => {
            let mut body = Map::new();
            if let Some(a) = action {
                body.insert("action".into(), json!(a));
            }
            if let Some(v) = auto_serve {
                body.insert("auto_serve".into(), json!(v));
            }
            if let Some(v) = auto_resume {
                body.insert("auto_resume_on_update".into(), json!(v));
            }
            if clear_budget_cap {
                body.insert("budget_cap_gpu_hours".into(), Value::Null);
            } else if let Some(cap) = budget_cap {
                body.insert(
                    "budget_cap_gpu_hours".into(),
                    json!(validate_budget_hours(&cap, "--budget-cap", 100_000.0)?),
                );
            }
            if let Some(slice) = run_budget {
                body.insert(
                    "default_run_gpu_hours".into(),
                    json!(validate_budget_hours(&slice, "--run-budget", 1000.0)?),
                );
            }
            if disable_idle_sleep {
                body.insert("idle_sleep_hours".into(), Value::Null);
            } else if let Some(hours) = idle_sleep_hours {
                body.insert("idle_sleep_hours".into(), json!(hours));
            }
            if body.is_empty() {
                return Err(CliError::with_details(
                    "Nothing to change",
                    "Pass at least one of --action, --auto-serve, --auto-resume, --budget-cap, \
                     --clear-budget-cap, --run-budget, --idle-sleep-hours, or --disable-idle-sleep.",
                ));
            }
            post_state(&client, &experience_id, Value::Object(body), format)
        }
        ExperienceCommand::Decide {
            experience_id,
            state,
            taken,
            effort,
            session_id,
            reset_session,
            feedback,
        } => decide_experience(
            &client,
            &experience_id,
            DecideInput {
                state,
                taken,
                effort,
                session_id,
                reset_session,
                feedback,
            },
            false,
            format,
        ),
        ExperienceCommand::Ask {
            experience_id,
            question,
        } => ask_experience(&client, &experience_id, &question, false, format),
        ExperienceCommand::Import(_) => unreachable!(),
    }
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn import(command: ExperienceImportCommand, format: Format, settings: &Settings) -> Result<()> {
    let (source, target) = match command {
        ExperienceImportCommand::Langfuse {
            experience_id,
            output,
            name,
            no_summary,
            host,
            public_key,
            secret_key,
            tag,
            environment,
            trace_name,
            user_id,
            session_id,
            from,
            to,
            min_score,
            only_scored,
            limit,
            include_io,
            no_observations,
        } => {
            let public_key = public_key
                .or_else(|| env_nonempty("LANGFUSE_PUBLIC_KEY"))
                .ok_or_else(|| {
                    CliError::with_details(
                        "Langfuse public key is missing",
                        "Set LANGFUSE_PUBLIC_KEY or pass --public-key.",
                    )
                })?;
            let secret_key = secret_key
                .or_else(|| env_nonempty("LANGFUSE_SECRET_KEY"))
                .ok_or_else(|| {
                    CliError::with_details(
                        "Langfuse secret key is missing",
                        "Set LANGFUSE_SECRET_KEY or pass --secret-key.",
                    )
                })?;
            let host = host
                .or_else(|| env_nonempty("LANGFUSE_HOST"))
                .unwrap_or_else(|| DEFAULT_LANGFUSE_HOST.to_string());
            let from = from
                .as_deref()
                .map(|v| imports::normalize_timestamp(v, "--from"))
                .transpose()?;
            let to = to
                .as_deref()
                .map(|v| imports::normalize_timestamp(v, "--to"))
                .transpose()?;
            let min_scores = min_score
                .iter()
                .map(|raw| ScoreThreshold::parse(raw))
                .collect::<Result<Vec<_>>>()?;
            (
                ImportSource::Langfuse(LangfuseOptions {
                    host,
                    public_key,
                    secret_key,
                    tags: tag,
                    environment,
                    trace_name,
                    user_id,
                    session_id,
                    from,
                    to,
                    min_scores,
                    only_scored,
                    limit,
                    include_io,
                    fetch_observations: !no_observations,
                }),
                ImportTarget {
                    experience_id,
                    output,
                    file_name: name,
                    include_summary: !no_summary,
                },
            )
        }
        ExperienceImportCommand::Langsmith {
            experience_id,
            output,
            name,
            no_summary,
            host,
            api_key,
            project,
            tag,
            filter,
            from,
            to,
            min_score,
            only_scored,
            limit,
            include_io,
            no_children,
        } => {
            let api_key = api_key
                .or_else(|| env_nonempty("LANGSMITH_API_KEY"))
                .ok_or_else(|| {
                    CliError::with_details(
                        "LangSmith API key is missing",
                        "Set LANGSMITH_API_KEY or pass --api-key.",
                    )
                })?;
            let host = host
                .or_else(|| env_nonempty("LANGSMITH_ENDPOINT"))
                .unwrap_or_else(|| DEFAULT_LANGSMITH_HOST.to_string());
            let from = from
                .as_deref()
                .map(|v| imports::normalize_timestamp(v, "--from"))
                .transpose()?;
            let to = to
                .as_deref()
                .map(|v| imports::normalize_timestamp(v, "--to"))
                .transpose()?;
            let min_scores = min_score
                .iter()
                .map(|raw| ScoreThreshold::parse(raw))
                .collect::<Result<Vec<_>>>()?;
            (
                ImportSource::LangSmith(LangSmithOptions {
                    host,
                    api_key,
                    project,
                    tags: tag,
                    filter,
                    from,
                    to,
                    min_scores,
                    only_scored,
                    limit,
                    include_io,
                    fetch_children: !no_children,
                }),
                ImportTarget {
                    experience_id,
                    output,
                    file_name: name,
                    include_summary: !no_summary,
                },
            )
        }
        ExperienceImportCommand::Hf {
            dataset,
            experience_id,
            output,
            name,
            no_summary,
            config,
            split,
            offset,
            limit,
            host,
            token,
        } => {
            let host = host
                .or_else(|| env_nonempty("HF_DATASETS_SERVER_URL"))
                .unwrap_or_else(|| DEFAULT_HF_HOST.to_string());
            let token = token.or_else(|| env_nonempty("HF_TOKEN"));
            (
                ImportSource::HuggingFace(HuggingFaceOptions {
                    host,
                    dataset,
                    config,
                    split,
                    offset,
                    limit,
                    token,
                }),
                ImportTarget {
                    experience_id,
                    output,
                    file_name: name,
                    include_summary: !no_summary,
                },
            )
        }
    };

    if let Some(name) = &target.file_name {
        validate_plain_filename(name, "--name")?;
    }
    let client = match &target.experience_id {
        Some(_) => Some(api_client(settings)?),
        None => None,
    };

    let bundle = imports::fetch(&source, target.file_name.as_deref())?;
    let data_name = validate_plain_filename(&bundle.data_filename, "--name")?;
    let summary_name = validate_plain_filename(&bundle.summary_filename, "--name")?;
    let jsonl_body = imports::serialize_jsonl(&bundle.records);

    let mut written_path: Option<String> = None;
    if let Some(path) = &target.output {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| {
                CliError::with_details(
                    "Could not create the output directory",
                    format!("{}: {e}", parent.display()),
                )
            })?;
        }
        std::fs::write(path, &jsonl_body).map_err(|e| {
            CliError::with_details(
                "Could not write the imported file",
                format!("{}: {e}", path.display()),
            )
        })?;
        written_path = Some(path.display().to_string());
    }

    let mut uploaded_files = Vec::new();
    if let (Some(client), Some(experience_id)) = (&client, &target.experience_id) {
        let dir = tempfile::tempdir().map_err(|e| {
            CliError::with_details("Could not create a temporary directory", e.to_string())
        })?;
        let data_path = dir.path().join(&data_name);
        std::fs::write(&data_path, &jsonl_body).map_err(|e| {
            CliError::with_details("Could not stage the imported JSONL", e.to_string())
        })?;
        let data_size = jsonl_body.len() as u64;
        if format == Format::Table {
            note(format!(
                "Uploading {data_name} ({}) as data...",
                format_size(data_size)
            ));
        }
        let agent = upload_agent();
        uploaded_files.push(sanitize_experience_file(&upload_experience_file(
            client,
            &agent,
            experience_id,
            &data_path,
            &data_name,
            "data",
            data_size,
        )?));

        if target.include_summary {
            let summary_path = dir.path().join(&summary_name);
            std::fs::write(&summary_path, &bundle.summary_markdown).map_err(|e| {
                CliError::with_details("Could not stage the import summary", e.to_string())
            })?;
            let summary_size = bundle.summary_markdown.len() as u64;
            if format == Format::Table {
                note(format!(
                    "Uploading {summary_name} ({}) as context...",
                    format_size(summary_size)
                ));
            }
            uploaded_files.push(sanitize_experience_file(&upload_experience_file(
                client,
                &agent,
                experience_id,
                &summary_path,
                &summary_name,
                "context",
                summary_size,
            )?));
        }
    }

    match format {
        Format::Json => {
            let mut result = Map::new();
            result.insert("source".into(), json!(bundle.source));
            result.insert("records".into(), json!(bundle.records.len()));
            result.insert("stats".into(), bundle.stats);
            if let Some(eid) = &target.experience_id {
                result.insert("experience_id".into(), json!(eid));
                result.insert("files".into(), Value::Array(uploaded_files));
            }
            if let Some(path) = written_path {
                result.insert("output".into(), json!(path));
            }
            print_json(&Value::Object(result));
        }
        Format::Table => {
            let count = bundle.records.len();
            if let Some(eid) = &target.experience_id {
                out(format!(
                    "Imported {count} record(s) from {} and uploaded {} file(s) to experience {eid}.",
                    bundle.source,
                    uploaded_files.len()
                ));
            }
            if let Some(path) = written_path {
                out(format!(
                    "Wrote {count} record(s) from {} to {path}.",
                    bundle.source
                ));
            }
        }
    }
    Ok(())
}

pub struct DecideInput {
    pub state: String,
    pub taken: Option<String>,
    pub effort: Option<String>,
    pub session_id: Option<String>,
    pub reset_session: bool,
    pub feedback: Option<String>,
}

/// Top-level `spine decide <ID>` — queries an Experience's live served model directly,
/// falling back once to legacy `/v1/models/{id}/decide` only on HTTP 404.
pub fn run_top_decide(
    id: String,
    input: DecideInput,
    format: Format,
    settings: &Settings,
) -> Result<()> {
    let client = api_client(settings)?;
    decide_experience(&client, &id, input, true, format)
}

/// Top-level `spine ask <ID> <QUESTION>` — asks an Experience's live model,
/// falling back once to legacy `/v1/chat/completions` only on HTTP 404.
pub fn run_top_ask(
    id: String,
    question: String,
    format: Format,
    settings: &Settings,
) -> Result<()> {
    let client = api_client(settings)?;
    ask_experience(&client, &id, &question, true, format)
}

/// Top-level `spine outcome <DECISION_ID>` — records outcome against `/v1/outcomes`.
pub fn run_top_outcome(
    decision_id: String,
    reward: Option<f64>,
    outcome: Option<String>,
    format: Format,
    settings: &Settings,
) -> Result<()> {
    let client = api_client(settings)?;
    if reward.is_none() && outcome.is_none() {
        return Err(CliError::new(
            "Give the reward (--reward), what happened (--outcome) or both.",
        ));
    }
    let mut body = json!({ "decision_id": decision_id });
    if let Some(r) = reward {
        if !r.is_finite() {
            return Err(CliError::new("--reward must be a finite number."));
        }
        body["reward"] = json!(r);
    }
    if let Some(o) = outcome {
        body["outcome"] = json_document(&o, "--outcome")?;
    }
    let raw = client.send_json("POST", &["v1", "outcomes"], Some(&body))?;
    let mut clean = json!({
        "decision_id": raw.get("decision_id").and_then(Value::as_str).unwrap_or(&decision_id),
        "recorded": true,
    });
    if let Some(r) = raw.get("reward").filter(|v| v.is_number()) {
        clean["reward"] = r.clone();
    }
    if let Some(ts) = raw.get("recorded_at").and_then(Value::as_str) {
        clean["recorded_at"] = json!(ts);
    }
    match format {
        Format::Json => print_json(&clean),
        Format::Table => out(format!("Recorded the outcome for answer {decision_id}.")),
    }
    Ok(())
}

fn decide_experience(
    client: &ApiClient,
    id: &str,
    input: DecideInput,
    allow_legacy_model_fallback: bool,
    format: Format,
) -> Result<()> {
    let session_id = input
        .session_id
        .as_deref()
        .map(|raw| validate_session_id(raw, "--session-id"))
        .transpose()?;
    if input.reset_session && session_id.is_none() {
        return Err(CliError::with_details(
            "--reset-session requires --session-id",
            "Pass --session-id <ID> alongside --reset-session.",
        ));
    }
    let state_val = json_document(&input.state, "--state")?;
    if !state_val.is_object() {
        return Err(CliError::with_details(
            "--state must be a JSON object",
            "Pass a JSON object matching the experience's input_schema.",
        ));
    }
    let mut body = json!({ "state": state_val });
    if let Some(taken) = input.taken {
        body["taken"] = json_document(&taken, "--taken")?;
    }
    if let Some(level) = input.effort.filter(|e| e.as_str() != "standard") {
        body["effort"] = json!(level);
    }
    if let Some(sid) = session_id {
        body["session_id"] = json!(sid);
    }
    if input.reset_session {
        body["reset_session"] = json!(true);
    }
    if let Some(raw_fb) = input.feedback {
        let fb_val = json_document(&raw_fb, "--feedback")?;
        body["feedback"] = validate_feedback(&fb_val, "--feedback")?;
    }

    match client.send_json("POST", &["v1", "experiences", id, "decide"], Some(&body)) {
        Ok(raw) => {
            let decision = sanitize_experience_decision(&raw);
            print_decision(&decision, format);
            Ok(())
        }
        Err(ApiError::Status { status: 404, .. }) if allow_legacy_model_fallback => {
            let raw = client.send_json("POST", &["v1", "models", id, "decide"], Some(&body))?;
            let decision = super::format::sanitize_decision(&raw);
            print_decision(&decision, format);
            Ok(())
        }
        Err(err) => Err(err.into()),
    }
}

fn ask_experience(
    client: &ApiClient,
    id: &str,
    question: &str,
    allow_legacy_model_fallback: bool,
    format: Format,
) -> Result<()> {
    let cleaned = super::project::validate_non_blank(question, "question", 8000)?;
    if matches!(format, Format::Table) {
        note("Asking the experience. An answer in words can take a moment.");
    }
    match client.send_json_slow(
        "POST",
        &["v1", "experiences", id, "ask"],
        Some(&json!({ "question": cleaned })),
    ) {
        Ok(raw) => {
            let answer = sanitize_ask_experience(&raw);
            match format {
                Format::Json => print_json(&answer),
                Format::Table => {
                    out(cell(answer.get("answer"), "The experience gave no answer."));
                    if let Some(decision) = answer.get("decision").filter(|d| d.is_object()) {
                        out("");
                        print_decision(decision, format);
                    }
                }
            }
            Ok(())
        }
        Err(ApiError::Status { status: 404, .. }) if allow_legacy_model_fallback => {
            let chat_body = json!({
                "model": id,
                "messages": [{ "role": "user", "content": cleaned }],
            });
            let raw =
                client.send_json_slow("POST", &["v1", "chat", "completions"], Some(&chat_body))?;
            let answer = super::format::sanitize_answer(&raw);
            match format {
                Format::Json => print_json(&answer),
                Format::Table => {
                    out(cell(
                        answer.pointer("/choices/0/message/content"),
                        "The model gave no answer.",
                    ));
                    if let Some(decision) = answer.get("decision").filter(|d| d.is_object()) {
                        out("");
                        print_decision(decision, format);
                    }
                }
            }
            Ok(())
        }
        Err(err) => Err(err.into()),
    }
}

fn post_state(client: &ApiClient, experience_id: &str, body: Value, format: Format) -> Result<()> {
    let status = sanitize_experience_status(&client.send_json(
        "POST",
        &["v1", "experiences", experience_id, "state"],
        Some(&body),
    )?);
    show_status(&status, format);
    Ok(())
}

fn list(
    client: &ApiClient,
    project: Option<&str>,
    include_archived: bool,
    format: Format,
) -> Result<()> {
    let mut query: Vec<(&str, &str)> = Vec::new();
    if let Some(p) = project.map(str::trim).filter(|s| !s.is_empty()) {
        query.push(("project_id", p));
    }
    if include_archived {
        query.push(("include_archived", "true"));
    }
    let raw = client.get_json(&["v1", "experiences"], &query)?;
    let experiences: Vec<Value> = object_rows(raw.get("experiences"), "the experience list")?
        .into_iter()
        .map(|row| sanitize_experience_summary(&Value::Object(row)))
        .collect();
    if format == Format::Json {
        print_json(&json!({ "experiences": experiences }));
        return Ok(());
    }
    let title = match experiences.len() {
        0 => "No experiences yet. Create one with 'spine experience create \"<Name>\" --project <SLUG> --brief \"...\"'"
            .to_string(),
        count => format!("{count} experience(s)"),
    };
    let mut table = TableView::new(&[
        "Experience ID",
        "Project",
        "Name",
        "Code name",
        "Stage",
        "Live",
        "Summary",
        "Updated",
    ])
    .titled(title);
    for exp in &experiences {
        let stage = cell(exp.get("stage"), "idle");
        let live = if exp.get("served").and_then(Value::as_bool).unwrap_or(false) {
            "Yes"
        } else {
            "No"
        };
        table.row([
            cell(exp.get("experience_id"), ""),
            cell(exp.get("project_slug").or(exp.get("project_id")), ""),
            cell(exp.get("name"), ""),
            cell(exp.get("code_name"), "-"),
            stage_label(&stage).to_string(),
            live.to_string(),
            cell(exp.get("summary"), ""),
            format_time(&cell(exp.get("updated_at"), "")),
        ]);
    }
    table.print();
    Ok(())
}

fn watch_status(
    client: &ApiClient,
    experience_id: &str,
    interval: u64,
    format: Format,
) -> Result<()> {
    let wait = if interval == 0 {
        Duration::from_millis(50)
    } else {
        Duration::from_secs(interval)
    };
    let tty = io::stdout().is_terminal() && format == Format::Table;
    let mut last_line = String::new();
    let mut width = 0usize;
    let mut transient_errors: u32 = 0;
    const MAX_WATCH_TRANSIENT_ERRORS: u32 = 10;

    loop {
        let raw_status = match client.get_json(&["v1", "experiences", experience_id, "status"], &[])
        {
            Ok(val) => {
                transient_errors = 0;
                val
            }
            Err(err) => {
                let transient = matches!(
                    err,
                    ApiError::Timeout { .. }
                        | ApiError::Connection { .. }
                        | ApiError::Status {
                            status: 429 | 500..=599,
                            ..
                        }
                );
                if transient && transient_errors < MAX_WATCH_TRANSIENT_ERRORS {
                    transient_errors += 1;
                    let backoff = wait
                        .max(Duration::from_secs(1))
                        .min(Duration::from_secs(30));
                    if format == Format::Table {
                        let msg = format!(
                            "Connection hiccup ({transient_errors}/{MAX_WATCH_TRANSIENT_ERRORS}); retrying status check..."
                        );
                        if tty {
                            let pad = width.saturating_sub(msg.len());
                            width = width.max(msg.len());
                            let _ = write!(io::stdout(), "\r{msg}{}", " ".repeat(pad));
                            let _ = io::stdout().flush();
                        } else if msg != last_line {
                            note(&msg);
                            last_line = msg;
                        }
                    }
                    sleep(backoff);
                    continue;
                }
                return Err(err.into());
            }
        };
        let status = sanitize_experience_status(&raw_status);
        let stage = cell(status.get("stage"), "idle");
        let summary = cell(status.get("summary"), "");
        let progress = status.get("progress_percent").and_then(Value::as_u64);
        let queue_pos = status.get("queue_position").and_then(Value::as_u64);
        let serving_status = cell(status.pointer("/serving/status"), "off");
        let auto_serve = status
            .get("auto_serve")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let mut detail_parts = Vec::new();
        if let Some(pos) = queue_pos {
            detail_parts.push(format!("queue #{pos}"));
        }
        if let Some(t) = TrainingMetrics::from_experience(&status) {
            if let Some((s, ts)) = t.step.zip(t.total_steps) {
                detail_parts.push(format!("step {s}/{ts}"));
            }
            if let Some(score) = t.best.as_ref().and_then(|b| b.score) {
                detail_parts.push(format!("best {}", fmt_score(score)));
            }
        }
        let stage_head = match (queue_pos, progress) {
            (Some(pos), _) => format!("Queued (#{pos})"),
            (None, Some(pct)) => format!("{} ({pct}%)", stage_label(&stage)),
            (None, None) => stage_label(&stage).to_string(),
        };
        let line = if detail_parts.is_empty() {
            format!("{stage_head} — {summary}")
        } else {
            format!("{stage_head} — {} — {summary}", detail_parts.join(" · "))
        };

        if format == Format::Table {
            if tty {
                let pad = width.saturating_sub(line.len());
                width = width.max(line.len());
                let _ = write!(io::stdout(), "\r{line}{}", " ".repeat(pad));
                let _ = io::stdout().flush();
            } else if line != last_line {
                out(&line);
                last_line = line;
            }
        }

        let settled = match stage.as_str() {
            "ready" => !(auto_serve && serving_status == "starting"),
            "needs_input" | "paused" | "archived" | "error" => true,
            _ => false,
        };
        if settled {
            if tty {
                let _ = writeln!(io::stdout());
            }
            show_status(&status, format);
            if stage == "error" {
                return Err(CliError::with_details(
                    "Experience stopped with an error",
                    summary,
                ));
            }
            return Ok(());
        }
        sleep(wait);
    }
}

fn show_status(status: &Value, format: Format) {
    if format == Format::Json {
        print_json(status);
        return;
    }
    let exp_id = cell(status.get("experience_id"), "");
    let stage = cell(status.get("stage"), "idle");
    let stage_text = match status.get("progress_percent").and_then(Value::as_u64) {
        Some(pct) => format!("{} ({pct}%)", stage_label(&stage)),
        None => stage_label(&stage).to_string(),
    };
    let training_opt = TrainingMetrics::from_experience(status);
    let serving_live = status
        .pointer("/serving/live")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let active = matches!(stage.as_str(), "setting_up" | "training" | "updating");
    let mut header_chips = vec![status_chip(
        if active { "◈" } else { "▪" },
        stage_label(&stage),
    )];
    if training_opt
        .as_ref()
        .is_some_and(|t| t.best_delta().is_some_and(|d| d > 0.0) || t.beats_baseline == Some(true))
    {
        header_chips.push(status_chip("◆", "above current"));
    }
    if serving_live {
        header_chips.push(status_chip("▪", "serving live"));
    }
    show(&format!(
        "{}  {}",
        eyebrow(&cell(status.get("name"), "Experience")),
        header_chips.join(" ")
    ));
    show(&plain_stage_rail(
        &stage,
        status.get("progress_percent").and_then(Value::as_u64),
        serving_live,
    ));
    out("");

    let mut view = TableView::properties(format!("Experience {exp_id}"));
    view.property("Name", cell(status.get("name"), ""));
    if let Some(code) = status.get("code_name").and_then(Value::as_str) {
        view.property("Code name", code);
    }
    if let Some(proj) = status
        .get("project_slug")
        .or_else(|| status.get("project_id"))
        .and_then(Value::as_str)
    {
        view.property("Project", proj);
    }
    view.property("Stage", stage_text);
    if let Some(pos) = status.get("queue_position").and_then(Value::as_u64) {
        view.property("Queue position", format!("#{pos}"));
    }
    view.property("Summary", cell(status.get("summary"), ""));

    if let Some(imp) = status.get("improvement").and_then(Value::as_object) {
        let headline = cell(imp.get("headline"), "");
        let conf = cell(imp.get("confidence"), "");
        let text = if conf.is_empty() {
            headline
        } else {
            format!("{headline} ({conf} confidence)")
        };
        view.property("Improvement", text);
    }

    if let Some(serving) = status.get("serving").and_then(Value::as_object) {
        let live = serving
            .get("live")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let st = cell(serving.get("status"), "off");
        let mut label = if live {
            "Live".to_string()
        } else {
            match st.as_str() {
                "starting" => "Starting".to_string(),
                "stopping" => "Stopping".to_string(),
                _ => "Off".to_string(),
            }
        };
        let mut caps = Vec::new();
        if serving
            .get("supports_sessions")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            caps.push("sessions");
        }
        if serving
            .get("supports_feedback")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            caps.push("feedback");
        }
        if serving
            .get("supports_chat")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            caps.push("ask");
        }
        if !caps.is_empty() {
            label.push_str(&format!(" ({})", caps.join(", ")));
        }
        view.property("Serving", label);
        if let Some(code) = serving.get("model_code_name").and_then(Value::as_str) {
            view.property(if live { "Live model" } else { "Model" }, code);
        }
        if let Some(count) = serving
            .get("decisions_count")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
        {
            view.property("Answers given", count.to_string());
        }
        if let Some(since) = serving.get("live_since").and_then(Value::as_str) {
            view.property("Live since", format_time(since));
        }
        if let Some(ms) = serving
            .get("latency_ms")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && *n >= 0.0)
        {
            view.property("Serving latency", fmt_latency_ms(ms));
        }
    }

    let auto_serve = status
        .get("auto_serve")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    view.property("Auto-serve", if auto_serve { "On" } else { "Off" });
    if let Some(pending) = status
        .get("pending_updates")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
    {
        view.property("Pending updates", pending.to_string());
    }
    if let Some(files) = status
        .get("files_count")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
    {
        view.property("Files", files.to_string());
    }
    if let Some(started) = status.get("started_at").and_then(Value::as_str) {
        view.property("Started", format_time(started));
    }
    let updated_raw = cell(status.get("updated_at"), "");
    let updated_rel = crate::output::format_relative_time(&updated_raw);
    let updated_utc = format_time(&updated_raw);
    let updated_display = if updated_rel.is_empty() || updated_rel == updated_utc {
        updated_utc
    } else {
        format!("{updated_rel} ({updated_utc})")
    };
    view.property("Updated", updated_display);
    view.print();

    if let Some(training) = training_opt {
        let mut tview = TableView::properties("Learning");
        if let Some(phase) = training.phase.as_deref() {
            tview.property(
                "Mode",
                format!("Adaptive ({})", crate::tui::adaptive_phase_label(phase)),
            );
        }
        if let Some((r, tr)) = training.round.zip(training.total_rounds) {
            tview.property("Round", format!("{r} / {tr}"));
        } else if let Some(r) = training.round {
            tview.property("Round", r.to_string());
        }
        if let Some((s, ts)) = training.step.zip(training.total_steps) {
            tview.property("Step", format!("{s} / {ts}"));
        } else if let Some(s) = training.step {
            tview.property("Step", s.to_string());
        }
        if let Some(actors) = training.actors {
            tview.property("Streams", fmt_compact_count(actors));
        }
        if let Some(trials) = training.episodes.or(training.rollouts) {
            tview.property("Trials", fmt_compact_count(trials));
        }
        if let Some(sims) = training.simulations {
            tview.property("Answers", fmt_compact_count(sims));
        }
        if let Some(rate) = training.episodes_per_sec.filter(|r| *r > 0.0) {
            tview.property("Speed", format!("{} trials/s", fmt_rate(rate)));
        }
        if let Some(elapsed) = training.elapsed_seconds {
            tview.property("Elapsed", fmt_duration_compact(elapsed));
        }
        let active = matches!(stage.as_str(), "setting_up" | "training" | "updating");
        if active {
            if let Some(eta) = training.eta_seconds.filter(|e| *e > 0.0) {
                tview.property("ETA", fmt_duration_compact(eta));
            }
        }
        if let Some(best) = training.best.as_ref().filter(|b| b.score.is_some()) {
            let score = best.score.unwrap_or(0.0);
            let mut text = fmt_score(score);
            if let Some(diff) = best.difference {
                text.push_str(&format!(" ({} vs current)", fmt_signed(diff)));
            }
            if let Some(step) = best.step {
                text.push_str(&format!(" @ step {step}"));
            } else if let Some(round) = best.round {
                text.push_str(&format!(" @ round {round}"));
            }
            tview.property("Best score", text);
        }
        if !training.checkpoints.is_empty() {
            tview.property("Saved versions", training.checkpoints.len().to_string());
        }
        out("");
        tview.print();

        if !training.learned.is_empty() {
            out("\nLearned:");
            for item in &training.learned {
                out(format!("  - {item}"));
            }
        }
    }

    if let Some(questions) = status
        .get("questions")
        .and_then(Value::as_array)
        .filter(|q| !q.is_empty())
    {
        out("\nQuestions to answer:");
        for q in questions {
            out(format!(
                "  [{}] {}",
                cell(q.get("id"), "q"),
                cell(q.get("question"), "")
            ));
        }
        out(format!(
            "\nReply with: spine experience update {exp_id} \"<your answer>\" --kind answer"
        ));
    }

    if let Some(activity) = status
        .get("recent_activity")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        out("\nRecent activity:");
        for item in activity.iter().rev().take(5).rev() {
            out(format!(
                "  {}  {}",
                format_time(&cell(item.get("at"), "")),
                cell(item.get("text"), "")
            ));
        }
    }

    if let Some(iface) = status.get("interface").and_then(Value::as_object) {
        for (title, key) in [
            ("Input schema:", "input_schema"),
            ("Output schema:", "output_schema"),
        ] {
            if let Some(schema) = iface.get(key).filter(|s| s.is_object()) {
                out(format!("\n{title}"));
                out(serde_json::to_string_pretty(schema).unwrap_or_default());
            }
        }
    }
}

fn show_update_response(resp: &Value, format: Format) {
    if format == Format::Json {
        print_json(resp);
        return;
    }
    let seq = cell(resp.get("update_seq"), "");
    let stage = cell(resp.get("stage"), "updating");
    let action = cell(resp.get("resume_action"), "");
    let summary = cell(resp.get("summary"), "");
    out(format!(
        "Recorded update #{seq} (stage: {}, action: {action}).",
        stage_label(&stage)
    ));
    if !summary.is_empty() {
        out(summary);
    }
    let files = resp
        .get("files_uploaded")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    if files > 0 {
        out(format!("Uploaded {files} file(s)."));
    }
}

fn print_decision(decision: &Value, format: Format) {
    if format == Format::Json {
        print_json(decision);
        return;
    }
    let compact = |v: Option<&Value>| v.map(Value::to_string).unwrap_or_default();
    let mut view = TableView::properties("Answer");
    view.property("Action", compact(decision.get("action")));
    if let Some(confidence) = decision.get("confidence").and_then(Value::as_f64) {
        view.property("Confidence", format!("{:.0}%", confidence * 100.0));
    }
    if let Some(val) = decision.get("value").and_then(Value::as_f64) {
        let text = format!("{val:.4}");
        let trimmed = text.trim_end_matches('0').trim_end_matches('.');
        view.property(
            "Expected outcome",
            if trimmed.is_empty() || trimmed == "-" {
                "0"
            } else {
                trimmed
            },
        );
    }
    if let Some(agrees) = decision.get("agrees_with_taken").and_then(Value::as_bool) {
        view.property("Same as what was done", if agrees { "Yes" } else { "No" });
    }
    if let Some(ms) = decision.get("latency_ms").and_then(Value::as_f64) {
        view.property("Latency", fmt_latency_ms(ms));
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
        let mut others = TableView::new(&["Action", "Share"]).titled("Alternatives");
        for one in alternatives {
            others.row([
                compact(one.get("action")),
                one.get("probability")
                    .or_else(|| one.get("prob"))
                    .and_then(Value::as_f64)
                    .map(|p| format!("{:.0}%", p * 100.0))
                    .unwrap_or_default(),
            ]);
        }
        others.print();
    }
}

pub(crate) fn validate_budget_hours(raw: &str, flag: &str, max_hours: f64) -> Result<String> {
    let text = raw.trim();
    let well_formed = !text.is_empty()
        && text.chars().all(|c| c.is_ascii_digit() || c == '.')
        && text.matches('.').count() <= 1
        && text
            .split('.')
            .nth(1)
            .is_none_or(|d| (1..=4).contains(&d.len()));
    match text.parse::<f64>() {
        Ok(hours) if well_formed && hours > 0.0 && hours <= max_hours => Ok(text.to_string()),
        _ => Err(CliError::with_details(
            format!("{flag} is not a usable usage limit"),
            format!("Give a number above 0 and at most {max_hours}, with at most four decimals."),
        )),
    }
}

fn check_cli_local_file(path: &Path) -> Result<(String, u64)> {
    let problem = |reason: &str| {
        CliError::with_details(
            "Cannot upload this file",
            format!("{}: {reason}", path.display()),
        )
    };
    let raw_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| problem("its name is not readable text"))?;
    let name = validate_plain_filename(raw_name, "file")?;
    let meta = std::fs::metadata(path).map_err(|e| problem(&e.to_string()))?;
    if !meta.is_file() {
        return Err(problem("it is not a regular file"));
    }
    if meta.len() == 0 {
        return Err(problem("it is empty"));
    }
    if meta.len() > MCP_MAX_LOCAL_FILE_BYTES {
        return Err(problem("it is larger than the 5 GiB file limit"));
    }
    Ok((name, meta.len()))
}

fn content_type(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some("csv") => "text/csv",
        Some("tsv") => "text/tab-separated-values",
        Some("json") => "application/json",
        Some("jsonl" | "ndjson") => "application/x-ndjson",
        Some("md" | "markdown") => "text/markdown",
        Some("txt" | "log") => "text/plain",
        Some("yaml" | "yml") => "application/yaml",
        Some("xml") => "application/xml",
        Some("html") => "text/html",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("xlsm") => "application/vnd.ms-excel.sheet.macroenabled.12",
        Some("xls") => "application/vnd.ms-excel",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("pdf") => "application/pdf",
        Some("parquet") => "application/vnd.apache.parquet",
        _ => "application/octet-stream",
    }
}

#[derive(Deserialize)]
struct ReservedExperienceFile {
    file: Value,
    upload: PresignedUpload,
}

#[derive(Deserialize)]
struct PresignedUpload {
    url: String,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

/// Reserve an Experience file, PUT bytes directly to signed object storage (without the
/// API key), and call `/complete`. Releases the reservation if the upload fails.
pub(crate) fn upload_experience_file(
    client: &ApiClient,
    agent: &ureq::Agent,
    experience_id: &str,
    path: &Path,
    name: &str,
    kind: &str,
    size: u64,
) -> Result<Value> {
    let public_kind = if kind == "data" { "data" } else { "context" };
    let request = json!({
        "name": name,
        "kind": public_kind,
        "size_bytes": size,
        "content_type": content_type(name),
    });
    let reserved = client.send_json(
        "POST",
        &["v1", "experiences", experience_id, "files"],
        Some(&request),
    )?;
    let reserved: ReservedExperienceFile = decode(&reserved, "the reserved experience file")?;
    let file_id = cell(
        reserved
            .file
            .get("file_id")
            .or_else(|| reserved.file.get("id")),
        "",
    );
    let sent = (|| -> Result<()> {
        let url = parse_upload_url(&reserved.upload.url)?;
        let failed = |reason: String| {
            CliError::with_details(
                format!("Could not upload {name}"),
                format!("{reason}. Upload links expire; run the command again for a fresh one."),
            )
        };
        let is_loopback = url.host().is_some_and(|h| match h {
            url::Host::Domain(d) => d.eq_ignore_ascii_case("localhost"),
            url::Host::Ipv4(ip) => ip.is_loopback(),
            url::Host::Ipv6(ip) => ip.is_loopback(),
        });
        const MAX_UPLOAD_ATTEMPTS: usize = 3;
        for attempt in 0..MAX_UPLOAD_ATTEMPTS {
            // Stream directly from disk with a 256 KiB buffer so multi-GB uploads use flat RAM.
            let source = File::open(path).map_err(|e| failed(e.to_string()))?;
            let reader = BufReader::with_capacity(256 * 1024, source);
            let mut put = agent.request_url("PUT", &url);
            let mut has_content_length = false;
            for (h_name, h_val) in &reserved.upload.headers {
                let lower = h_name.to_ascii_lowercase();
                if matches!(
                    lower.as_str(),
                    "authorization" | "x-api-key" | "cookie" | "proxy-authorization"
                ) {
                    continue;
                }
                if lower == "content-length" {
                    has_content_length = true;
                }
                put = put.set(h_name, h_val);
            }
            if !has_content_length {
                put = put.set("Content-Length", &size.to_string());
            }
            let outcome = put.send(reader);
            let (err, retryable) = match outcome {
                Ok(response) if (200..300).contains(&response.status()) => return Ok(()),
                Ok(response) if (300..400).contains(&response.status()) => (
                    failed(
                        "the upload link answered with a redirect, which is not followed".into(),
                    ),
                    false,
                ),
                Ok(response) => {
                    let st = response.status();
                    (
                        failed(format!("the upload link answered with HTTP {st}")),
                        st == 429 || (500..=599).contains(&st),
                    )
                }
                Err(ureq::Error::Status(status, _)) => (
                    failed(format!("the upload link answered with HTTP {status}")),
                    status == 429 || (500..=599).contains(&status),
                ),
                Err(ureq::Error::Transport(transport)) => (
                    failed(format!("the upload transport failed: {}", transport.kind())),
                    true,
                ),
            };
            if retryable && attempt + 1 < MAX_UPLOAD_ATTEMPTS {
                let backoff = if is_loopback {
                    Duration::from_millis(50 * (1u64 << attempt))
                } else {
                    Duration::from_secs(1u64 << attempt)
                };
                sleep(backoff);
                continue;
            }
            return Err(err);
        }
        unreachable!("upload retry loop always returns")
    })();
    if let Err(error) = sent {
        if !file_id.is_empty() {
            let _ = client.send(
                "DELETE",
                &["v1", "experiences", experience_id, "files", &file_id],
                None,
            );
        }
        return Err(error);
    }
    let completed = client.send_json(
        "POST",
        &[
            "v1",
            "experiences",
            experience_id,
            "files",
            &file_id,
            "complete",
        ],
        None,
    )?;
    Ok(sanitize_experience_file(&completed))
}

fn file_kind_str(kind: ExperienceFileKind) -> &'static str {
    match kind {
        ExperienceFileKind::Data => "data",
        ExperienceFileKind::Context => "context",
    }
}

fn update_kind_str(kind: ExperienceUpdateKind) -> &'static str {
    match kind {
        ExperienceUpdateKind::Progress => "progress",
        ExperienceUpdateKind::Blocker => "blocker",
        ExperienceUpdateKind::GoalChange => "goal_change",
        ExperienceUpdateKind::Answer => "answer",
        ExperienceUpdateKind::Feedback => "feedback",
        ExperienceUpdateKind::Data => "data",
    }
}
