//! `spine task`: tasks, their text and their files.
//!
//! A task is the same task in the web console and here. Files do not pass
//! through the API: the server reserves a file and answers with a signed
//! link, the file goes straight to storage, and the server then checks that
//! it arrived. Signed links never receive the API key.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::cli::{FileKind, TaskCommand, TaskFields, TaskImportCommand};
use crate::commands::api_client;
use crate::config::Settings;
use crate::download::fetch_to_file;
use crate::error::{CliError, Result};
use crate::http::{decode, download_agent, parse_upload_url, public_text, ApiClient};
use crate::imports::{
    self, HuggingFaceOptions, ImportSource, ImportTarget, LangSmithOptions, LangfuseOptions,
    ScoreThreshold, DEFAULT_HF_HOST, DEFAULT_LANGFUSE_HOST, DEFAULT_LANGSMITH_HOST,
};
use crate::output::{
    cell, format_size, format_time, note, object_rows, out, print_json, Format, TableView,
};
use crate::prompt::confirm;

pub fn run(command: TaskCommand, format: Format, settings: &Settings) -> Result<()> {
    if let TaskCommand::Import(import_command) = command {
        return import(*import_command, format, settings);
    }
    let client = api_client(settings)?;
    match command {
        TaskCommand::Import(_) => unreachable!(),
        TaskCommand::List => list(&client, format),
        TaskCommand::Worlds => worlds(&client, format),
        TaskCommand::Create {
            fields,
            data,
            knowledge,
        } => create(&client, &fields, &data, &knowledge, format),
        TaskCommand::Info { task_id } => {
            let task = client.get_json(&["v1", "tasks", &task_id], &[])?;
            show(&task, format)
        }
        TaskCommand::Update { task_id, fields } => {
            let body = body_of(&fields)?;
            if body.is_empty() {
                return Err(CliError::with_details(
                    "Nothing to change",
                    "Give at least one of --name, --prompt, --world-id, --goal, --success, --current-method, \
                     --constraints, --instructions or --instructions-file.",
                ));
            }
            let task = client.send_json(
                "PATCH",
                &["v1", "tasks", &task_id],
                Some(&Value::Object(body)),
            )?;
            show(&task, format)
        }
        TaskCommand::Upload {
            task_id,
            files,
            kind,
        } => {
            check_files(&files)?;
            let uploaded = upload_all(&client, &task_id, &files, kind)?;
            match format {
                Format::Json => print_json(&json!({"files": uploaded})),
                Format::Table => out(format!(
                    "Uploaded {} file(s) to task {task_id}.",
                    uploaded.len()
                )),
            }
            Ok(())
        }
        TaskCommand::Download {
            task_id,
            output,
            force,
        } => download(&client, settings, &task_id, output, force, format),
        TaskCommand::RemoveFile {
            task_id,
            name,
            kind,
        } => remove_file(&client, &task_id, &name, kind, format),
        TaskCommand::Delete { task_id, yes } => delete(&client, &task_id, yes, format),
    }
}

/// The JSON body for the text options that were given.
fn body_of(fields: &TaskFields) -> Result<Map<String, Value>> {
    if let Some(prompt) = &fields.prompt {
        if prompt.trim().is_empty()
            || prompt.chars().count() > 4000
            || prompt
                .replace("\r\n", "\n")
                .trim()
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
        {
            return Err(CliError::with_details(
                "Invalid prompt",
                "Use 1 to 4000 characters of text.",
            ));
        }
    }
    let mut body = Map::new();
    let instructions = match &fields.instructions_file {
        Some(path) => Some(std::fs::read_to_string(path).map_err(|e| {
            CliError::with_details(
                "Could not read the instructions file",
                format!("{}: {e}", path.display()),
            )
        })?),
        None => fields.instructions.clone(),
    };
    for (key, value) in [
        ("name", &fields.name),
        ("goal", &fields.goal),
        ("prompt", &fields.prompt),
        ("success", &fields.success),
        ("current_method", &fields.current_method),
        ("constraints", &fields.constraints),
        ("instructions", &instructions),
    ] {
        if let Some(value) = value {
            body.insert(key.to_string(), json!(value));
        }
    }
    if let Some(id) = &fields.world_id {
        body.insert(
            "world_id".into(),
            if id.is_empty() {
                Value::Null
            } else {
                world_id(id)?
            },
        );
    }
    Ok(body)
}

pub(super) fn world_id(id: &str) -> Result<Value> {
    if id.len() <= 63
        && public_text(id)
        && !id.starts_with('-')
        && !id.ends_with('-')
        && id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    {
        return Ok(json!(id));
    }
    Err(CliError::with_details(
        "Invalid world ID",
        "Choose a world from 'spine task worlds'.",
    ))
}

fn worlds(client: &ApiClient, format: Format) -> Result<()> {
    let response = client.get_json(&["v1", "worlds"], &[])?;
    let mut rows = Vec::new();
    let mut table = TableView::new(&["World ID", "Name", "Description"]).titled("Available worlds");
    for row in object_rows(response.get("worlds"), "the world list")? {
        let (Some(id), Some(name), Some(description)) = (
            row.get("id").and_then(Value::as_str),
            row.get("name").and_then(Value::as_str),
            row.get("description").and_then(Value::as_str),
        ) else {
            continue;
        };
        if world_id(id).is_ok() && public_text(name) && public_text(description) {
            rows.push(json!({"id":id,"name":name,"description":description}));
            table.row([id, name, description]);
        }
    }
    match format {
        Format::Json => print_json(&json!({"worlds":rows})),
        Format::Table => table.print(),
    }
    Ok(())
}

fn public_task(task: &Value) -> Value {
    let mut safe = json!({});
    for key in [
        "id",
        "name",
        "world_id",
        "prompt",
        "goal",
        "success",
        "current_method",
        "constraints",
        "instructions",
        "created_via",
        "created_by",
        "created_at",
        "updated_at",
        "file_count",
        "total_bytes",
    ] {
        if let Some(v) = task.get(key) {
            if !v.is_object()
                && !v.is_array()
                && (key != "world_id" || v.as_str().is_some_and(|s| world_id(s).is_ok()))
            {
                safe[key] = v.clone();
            }
        }
    }
    if let Some(files) = task.get("files").and_then(Value::as_array) {
        safe["files"] = Value::Array(
            files
                .iter()
                .map(|file| {
                    let mut row = json!({});
                    for key in [
                        "id",
                        "kind",
                        "name",
                        "size_bytes",
                        "content_type",
                        "status",
                        "created_via",
                        "created_at",
                        "uploaded_at",
                    ] {
                        if let Some(v) = file.get(key).filter(|v| !v.is_object() && !v.is_array()) {
                            row[key] = v.clone();
                        }
                    }
                    row
                })
                .collect(),
        );
    }
    safe
}

fn origin(value: Option<&Value>) -> &'static str {
    match value.and_then(Value::as_str) {
        Some("console") => "Console",
        Some("api_key") => "CLI",
        _ => "",
    }
}

pub(crate) fn size_of(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_u64)
        .map(format_size)
        .unwrap_or_default()
}

fn list(client: &ApiClient, format: Format) -> Result<()> {
    let response = client.get_json(&["v1", "tasks"], &[])?;
    let rows = object_rows(response.get("tasks"), "the task list")?;
    if format == Format::Json {
        let tasks: Vec<_> = rows
            .into_iter()
            .map(|row| public_task(&Value::Object(row)))
            .collect();
        print_json(&json!({"tasks":tasks}));
        return Ok(());
    }
    let mut view = TableView::new(&[
        "Task ID",
        "Name",
        "Files",
        "Size",
        "Created from",
        "Updated",
    ])
    .titled(match rows.len() {
        0 => "No tasks yet. Create one with 'spine task create --goal ...'".to_string(),
        count => format!("{count} task(s)"),
    });
    for row in &rows {
        view.row([
            cell(row.get("id"), ""),
            cell(row.get("name"), ""),
            cell(row.get("file_count"), "0"),
            size_of(row.get("total_bytes")),
            origin(row.get("created_via")).to_string(),
            format_time(&cell(row.get("updated_at"), "")),
        ]);
    }
    view.print();
    Ok(())
}

fn show(task: &Value, format: Format) -> Result<()> {
    let task = public_task(task);
    if format == Format::Json {
        print_json(&task);
        return Ok(());
    }
    let mut view = TableView::properties(format!("Task {}", cell(task.get("id"), "")));
    view.property("Name", cell(task.get("name"), ""));
    for (label, key) in [
        ("World", "world_id"),
        ("Goal", "goal"),
        ("Success", "success"),
        ("Current method", "current_method"),
        ("Constraints", "constraints"),
        ("Instructions", "instructions"),
    ] {
        if let Some(text) = task.get(key).and_then(Value::as_str) {
            view.property(label, text);
        }
    }
    view.property(
        "Created",
        format!(
            "{} from the {} by {}",
            format_time(&cell(task.get("created_at"), "")),
            origin(task.get("created_via"))
                .to_lowercase()
                .replace("cli", "CLI"),
            cell(task.get("created_by"), "")
        ),
    );
    view.property("Updated", format_time(&cell(task.get("updated_at"), "")));
    view.print();

    let files = object_rows(task.get("files"), "the task's files")?;
    let mut table =
        TableView::new(&["Folder", "File", "Size", "Status", "Uploaded from"]).titled(match files
            .len()
        {
            0 => "No files. Add some with 'spine task upload'".to_string(),
            count => format!("{count} file(s)"),
        });
    for file in &files {
        table.row([
            cell(file.get("kind"), ""),
            cell(file.get("name"), ""),
            size_of(file.get("size_bytes")),
            cell(file.get("status"), ""),
            origin(file.get("created_via")).to_string(),
        ]);
    }
    table.print();
    Ok(())
}

fn create(
    client: &ApiClient,
    fields: &TaskFields,
    data: &[PathBuf],
    knowledge: &[PathBuf],
    format: Format,
) -> Result<()> {
    let body = body_of(fields)?;
    if fields.world_id.as_deref() == Some("") {
        return Err(CliError::with_details(
            "Invalid world ID",
            "Choose a world from 'spine task worlds'.",
        ));
    }
    if !body
        .get("goal")
        .or_else(|| body.get("prompt"))
        .and_then(Value::as_str)
        .is_some_and(|goal| !goal.trim().is_empty())
    {
        return Err(CliError::with_details(
            "A task needs a goal",
            "Describe the task with --prompt or give --goal \"...\".",
        ));
    }
    // Every file is checked before anything is created.
    check_files(data)?;
    check_files(knowledge)?;
    let task = client.send_json("POST", &["v1", "tasks"], Some(&Value::Object(body)))?;
    let task_id = cell(task.get("id"), "");
    if format == Format::Table {
        out(format!(
            "Created task {task_id} ({}).",
            cell(task.get("name"), "")
        ));
    }
    let mut failure = None;
    for (paths, kind) in [(data, FileKind::Data), (knowledge, FileKind::Knowledge)] {
        if failure.is_none() {
            failure = upload_all(client, &task_id, paths, kind).err();
        }
    }
    if let Some(mut error) = failure {
        let hint = format!("The task {task_id} exists; add the remaining files with 'spine task upload {task_id} <FILE>'.");
        error.details = Some(match error.details {
            Some(details) => format!("{details}\n{hint}"),
            None => hint,
        });
        return Err(error);
    }
    let task = client.get_json(&["v1", "tasks", &task_id], &[])?;
    match format {
        Format::Json => print_json(&public_task(&task)),
        Format::Table => out(format!(
            "The task has {} file(s). It is in the web console too.",
            cell(task.get("file_count"), "0")
        )),
    }
    Ok(())
}

struct Local<'a> {
    path: &'a Path,
    name: &'a str,
    size: u64,
}

fn local(path: &Path) -> Result<Local<'_>> {
    let problem = |reason: &str| {
        CliError::with_details(
            "Cannot upload this file",
            format!("{}: {reason}", path.display()),
        )
    };
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| problem("its name is not readable text"))?;
    let metadata = std::fs::metadata(path).map_err(|e| problem(&e.to_string()))?;
    if !metadata.is_file() {
        return Err(problem("it is not a file"));
    }
    if metadata.len() == 0 {
        return Err(problem("it is empty"));
    }
    Ok(Local {
        path,
        name,
        size: metadata.len(),
    })
}

fn check_files(paths: &[PathBuf]) -> Result<()> {
    paths.iter().try_for_each(|path| local(path).map(|_| ()))
}

fn content_type(name: &str) -> &'static str {
    let extension = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    match extension.as_deref() {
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

/// What to do about a file whose format is not read yet when a model is
/// trained, or None. The console keeps the same list. It never stops an upload.
fn advice(name: &str) -> Option<&'static str> {
    let extension = name
        .rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "" | "csv" | "tsv" | "tab" | "psv" | "json" | "jsonl" | "ndjson" | "xlsx" | "xlsm"
        | "docx" | "md" | "markdown" | "txt" | "rst" | "log" | "yaml" | "yml" | "xml" | "html"
        | "htm" | "toml" | "ini" => None,
        "xls" | "xlsb" | "ods" | "numbers" => Some(
            "this spreadsheet format is not read yet: save it as Excel (.xlsx) or CSV to have it used",
        ),
        "doc" | "odt" | "pages" | "rtf" | "pdf" => Some(
            "this document format is not read yet: save it as Word (.docx), Markdown or text to have it used",
        ),
        _ => Some(
            "this format is kept with the task but not read yet (read today: CSV, Excel .xlsx, JSON, JSON Lines, Markdown, Word .docx and text)",
        ),
    }
}

#[derive(Deserialize)]
struct Reserved {
    file: Value,
    upload: Upload,
}

#[derive(Deserialize)]
struct Upload {
    url: String,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

fn upload_all(
    client: &ApiClient,
    task_id: &str,
    paths: &[PathBuf],
    kind: FileKind,
) -> Result<Vec<Value>> {
    let agent = download_agent();
    let mut uploaded = Vec::new();
    for path in paths {
        let file = local(path)?;
        note(format!(
            "Uploading {} ({}) to {}/",
            file.name,
            format_size(file.size),
            kind.as_str()
        ));
        uploaded.push(upload_one(client, &agent, task_id, &file, kind)?);
        if let Some(advice) = advice(file.name) {
            note(format!("Note: {}: {advice}.", file.name));
        }
    }
    Ok(uploaded)
}

/// Reserve the file, send its bytes to the signed link, and have the server
/// confirm them. A reservation whose upload failed is released again.
fn upload_one(
    client: &ApiClient,
    agent: &ureq::Agent,
    task_id: &str,
    file: &Local<'_>,
    kind: FileKind,
) -> Result<Value> {
    let request = json!({
        "name": file.name,
        "kind": kind.as_str(),
        "size_bytes": file.size,
        "content_type": content_type(file.name),
    });
    let reserved = client.send_json("POST", &["v1", "tasks", task_id, "files"], Some(&request))?;
    let reserved: Reserved = decode(&reserved, "the reserved file")?;
    let file_id = cell(reserved.file.get("id"), "");
    let sent = (|| -> Result<()> {
        let url = parse_upload_url(&reserved.upload.url)?;
        let failed = |reason: String| {
            CliError::with_details(
                format!("Could not upload {}", file.name),
                format!("{reason}. Upload links expire; run the command again for a fresh one."),
            )
        };
        let source = File::open(file.path).map_err(|e| failed(e.to_string()))?;
        let mut put = agent.request_url("PUT", &url);
        for (name, value) in &reserved.upload.headers {
            put = put.set(name, value);
        }
        match put.send(source) {
            Ok(response) if (200..300).contains(&response.status()) => Ok(()),
            Ok(response) => Err(failed(format!(
                "the link answered with HTTP {}",
                response.status()
            ))),
            Err(ureq::Error::Status(status, _)) => {
                Err(failed(format!("the link answered with HTTP {status}")))
            }
            Err(ureq::Error::Transport(transport)) => Err(failed(transport.to_string())),
        }
    })();
    if let Err(error) = sent {
        let _ = client.send("DELETE", &["v1", "tasks", task_id, "files", &file_id], None);
        return Err(error);
    }
    Ok(client.send_json(
        "POST",
        &["v1", "tasks", task_id, "files", &file_id, "complete"],
        None,
    )?)
}

/// A name from the server is used as a file name only if it is one.
fn plain_name(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(_)))
        && components.next().is_none()
        && !name.contains(['/', '\\', '\0'])
}

fn folder_name(task: &Value) -> String {
    let name = cell(task.get("name"), "");
    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let slug: Vec<&str> = slug.split('-').filter(|part| !part.is_empty()).collect();
    if slug.is_empty() {
        format!(
            "task-{}",
            cell(task.get("id"), "").chars().take(8).collect::<String>()
        )
    } else {
        slug.join("-").chars().take(60).collect()
    }
}

fn download(
    client: &ApiClient,
    settings: &Settings,
    task_id: &str,
    output: Option<PathBuf>,
    force: bool,
    format: Format,
) -> Result<()> {
    let task = public_task(&client.get_json(&["v1", "tasks", task_id], &[])?);
    let files = object_rows(task.get("files"), "the task's files")?;
    let directory = output.unwrap_or_else(|| PathBuf::from(folder_name(&task)));
    let io_error = |path: &Path, e: std::io::Error| {
        CliError::with_details(
            "Could not write the task folder",
            format!("{}: {e}", path.display()),
        )
    };
    let occupied = std::fs::read_dir(&directory)
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false);
    if occupied && !force {
        return Err(CliError::with_details(
            format!("{} is not empty", directory.display()),
            "Choose another directory with -o, or pass --force to write into it.",
        ));
    }
    let agent = download_agent();
    let mut listed: BTreeMap<&str, Vec<String>> =
        BTreeMap::from([("data", Vec::new()), ("knowledge", Vec::new())]);
    for file in &files {
        let (name, kind) = (cell(file.get("name"), ""), cell(file.get("kind"), ""));
        if file.get("status").and_then(Value::as_str) != Some("ready") {
            note(format!(
                "Skipping {kind}/{name}: its upload was not completed."
            ));
            continue;
        }
        let Some(entries) = listed.get_mut(kind.as_str()) else {
            return Err(CliError::with_details(
                "The server returned an unexpected response",
                format!("a file of kind '{kind}'"),
            ));
        };
        if !plain_name(&name) {
            return Err(CliError::with_details(
                "Refusing to write a file outside the task folder",
                format!("The server named a file '{name}'."),
            ));
        }
        let folder = directory.join(&kind);
        std::fs::create_dir_all(&folder).map_err(|e| io_error(&folder, e))?;
        let file_id = cell(file.get("id"), "");
        let link = client.get_json(
            &["v1", "tasks", task_id, "files", &file_id, "download"],
            &[],
        )?;
        let url = link.get("url").and_then(Value::as_str).ok_or_else(|| {
            CliError::with_details(
                "The server returned an unexpected response",
                "a download without a link",
            )
        })?;
        let written = fetch_to_file(
            &agent,
            url,
            &folder.join(&name),
            &name,
            format == Format::Table,
        )?;
        if Some(written) != file.get("size_bytes").and_then(Value::as_u64) {
            let _ = std::fs::remove_file(folder.join(&name));
            return Err(CliError::with_details(
                format!("Could not download {name}"),
                "The file that arrived is not the size the server recorded.",
            ));
        }
        entries.push(format!("{kind}/{name}"));
    }
    std::fs::create_dir_all(&directory).map_err(|e| io_error(&directory, e))?;
    let mut document = Map::new();
    for key in [
        "world_id",
        "prompt",
        "goal",
        "success",
        "current_method",
        "constraints",
        "instructions",
    ] {
        if let Some(text) = task.get(key).and_then(Value::as_str) {
            document.insert(key.to_string(), json!(text));
        }
    }
    if document.contains_key("prompt") && document.get("prompt") == document.get("goal") {
        document.remove("goal");
    }
    document.insert("data".into(), json!(listed["data"]));
    document.insert("knowledge".into(), json!(listed["knowledge"]));
    document.insert(
        "source".into(),
        json!({"task_id": task.get("id"), "name": task.get("name"), "api": settings.base_url}),
    );
    let task_file = directory.join("task.json");
    let text = serde_json::to_string_pretty(&Value::Object(document))
        .expect("a JSON value always serializes");
    std::fs::write(&task_file, text + "\n").map_err(|e| io_error(&task_file, e))?;
    let count = listed.values().map(Vec::len).sum::<usize>();
    match format {
        Format::Json => print_json(
            &json!({"directory": directory.display().to_string(), "task_id": task.get("id"), "files": count}),
        ),
        Format::Table => out(format!(
            "Wrote task.json and {count} file(s) to {}",
            directory.display()
        )),
    }
    Ok(())
}

fn remove_file(
    client: &ApiClient,
    task_id: &str,
    name: &str,
    kind: FileKind,
    format: Format,
) -> Result<()> {
    let task = client.get_json(&["v1", "tasks", task_id], &[])?;
    let files = object_rows(task.get("files"), "the task's files")?;
    let found = files.iter().find(|file| {
        file.get("name").and_then(Value::as_str) == Some(name)
            && file.get("kind").and_then(Value::as_str) == Some(kind.as_str())
    });
    let Some(file) = found else {
        return Err(CliError::with_details(
            format!("The task has no file {}/{name}", kind.as_str()),
            format!("See its files with 'spine task info {task_id}'."),
        ));
    };
    client.send(
        "DELETE",
        &["v1", "tasks", task_id, "files", &cell(file.get("id"), "")],
        None,
    )?;
    match format {
        Format::Json => print_json(&json!({"removed": format!("{}/{name}", kind.as_str())})),
        Format::Table => out(format!(
            "Removed {}/{name} from task {task_id}.",
            kind.as_str()
        )),
    }
    Ok(())
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn import(command: TaskImportCommand, format: Format, settings: &Settings) -> Result<()> {
    let (source, target) = match command {
        TaskImportCommand::Langfuse {
            task_id,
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
                    task_id,
                    output,
                    file_name: name,
                    include_summary: !no_summary,
                },
            )
        }
        TaskImportCommand::Langsmith {
            task_id,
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
                    task_id,
                    output,
                    file_name: name,
                    include_summary: !no_summary,
                },
            )
        }
        TaskImportCommand::Hf {
            dataset,
            task_id,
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
                    task_id,
                    output,
                    file_name: name,
                    include_summary: !no_summary,
                },
            )
        }
    };

    if let Some(name) = &target.file_name {
        if !plain_name(name) {
            return Err(CliError::with_details(
                "Invalid --name",
                format!("'{name}' must be a plain file name with no slashes."),
            ));
        }
    }
    // Check Spine credentials before pulling external data when uploading to a task.
    let client = match &target.task_id {
        Some(_) => Some(api_client(settings)?),
        None => None,
    };

    let bundle = imports::fetch(&source, target.file_name.as_deref())?;
    if !plain_name(&bundle.data_filename) || !plain_name(&bundle.summary_filename) {
        return Err(CliError::with_details(
            "Invalid imported file name",
            "Pass a plain file name with --name (for example traces.jsonl).",
        ));
    }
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
    if let (Some(client), Some(task_id)) = (&client, &target.task_id) {
        let dir = tempfile::tempdir().map_err(|e| {
            CliError::with_details("Could not create a temporary directory", e.to_string())
        })?;
        let data_path = dir.path().join(&bundle.data_filename);
        std::fs::write(&data_path, &jsonl_body).map_err(|e| {
            CliError::with_details("Could not stage the imported JSONL", e.to_string())
        })?;
        let data_file = local(&data_path)?;
        let agent = download_agent();
        note(format!(
            "Uploading {} ({}) to data/",
            data_file.name,
            format_size(data_file.size)
        ));
        uploaded_files.push(upload_one(
            client,
            &agent,
            task_id,
            &data_file,
            FileKind::Data,
        )?);

        if target.include_summary {
            let summary_path = dir.path().join(&bundle.summary_filename);
            std::fs::write(&summary_path, &bundle.summary_markdown).map_err(|e| {
                CliError::with_details("Could not stage the import summary", e.to_string())
            })?;
            let summary_file = local(&summary_path)?;
            note(format!(
                "Uploading {} ({}) to knowledge/",
                summary_file.name,
                format_size(summary_file.size)
            ));
            uploaded_files.push(upload_one(
                client,
                &agent,
                task_id,
                &summary_file,
                FileKind::Knowledge,
            )?);
        }
    }

    match format {
        Format::Json => {
            let mut result = Map::new();
            result.insert("source".into(), json!(bundle.source));
            result.insert("records".into(), json!(bundle.records.len()));
            result.insert("stats".into(), bundle.stats);
            if let Some(tid) = &target.task_id {
                result.insert("task_id".into(), json!(tid));
                result.insert("files".into(), Value::Array(uploaded_files));
            }
            if let Some(path) = written_path {
                result.insert("output".into(), json!(path));
            }
            print_json(&Value::Object(result));
        }
        Format::Table => {
            let count = bundle.records.len();
            if let Some(tid) = &target.task_id {
                out(format!(
                    "Imported {count} record(s) from {} and uploaded {} file(s) to task {tid}.",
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

fn delete(client: &ApiClient, task_id: &str, yes: bool, format: Format) -> Result<()> {
    let task = client.get_json(&["v1", "tasks", task_id], &[])?;
    if !yes {
        note(format!(
            "Will delete task '{}' and its {} file(s), here and in the web console.",
            cell(task.get("name"), ""),
            cell(task.get("file_count"), "0")
        ));
        note("This is permanent and cannot be undone.");
        if !confirm("Delete the task?") {
            note("Nothing was deleted.");
            return Ok(());
        }
    }
    client.send("DELETE", &["v1", "tasks", task_id], None)?;
    match format {
        Format::Json => print_json(&json!({"deleted": task_id})),
        Format::Table => out(format!("Deleted task {task_id}.")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_name_is_written() {
        for name in ["orders.csv", "satış verisi (2026).csv", "a b.txt"] {
            assert!(plain_name(name), "{name}");
        }
        for name in ["", ".", "..", "../x", "a/b", "a\\b", "/etc/hosts", "x\0y"] {
            assert!(!plain_name(name), "{name}");
        }
    }

    #[test]
    fn a_folder_is_named_after_the_task() {
        assert_eq!(
            folder_name(&json!({"id": "abc", "name": "Dispatch: v2 (EU)"})),
            "dispatch-v2-eu"
        );
        assert_eq!(
            folder_name(&json!({"id": "0123456789abcdef", "name": "satış"})),
            "sat"
        );
        assert_eq!(
            folder_name(&json!({"id": "0123456789abcdef", "name": "!!!"})),
            "task-01234567"
        );
    }

    #[test]
    fn content_types_follow_the_extension() {
        assert_eq!(content_type("Orders.CSV"), "text/csv");
        assert_eq!(content_type("notes.md"), "text/markdown");
        assert_eq!(content_type("archive"), "application/octet-stream");
        assert_eq!(
            content_type("Orders 2026.XLSX"),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        );
        assert_eq!(
            content_type("rules.docx"),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        );
        assert_eq!(content_type("events.jsonl"), "application/x-ndjson");
    }

    #[test]
    fn a_format_that_is_not_read_yet_gets_a_note_and_one_that_is_gets_none() {
        for name in [
            "orders.csv",
            "orders.xlsx",
            "events.JSONL",
            "rules.md",
            "rules.docx",
            "notes.txt",
            "README",
            ".hidden",
        ] {
            assert_eq!(advice(name), None, "{name}");
        }
        assert!(advice("orders.xls")
            .unwrap()
            .contains("Excel (.xlsx) or CSV"));
        assert!(advice("manual.pdf")
            .unwrap()
            .contains("Word (.docx), Markdown or text"));
        assert!(advice("table.parquet").unwrap().contains("not read yet"));
    }
}
