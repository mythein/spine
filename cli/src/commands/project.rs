//! `spine project`: first-class Projects with shared intent, persistent context,
//! and workspace default (`.spine-project`).

use std::path::Path;

use serde_json::{json, Map, Value};

use crate::cli::ProjectCommand;
use crate::commands::api_client;
use crate::config::Settings;
use crate::error::{CliError, Result};
use crate::http::ApiClient;
use crate::opaque::{sanitize_project, stage_label};
use crate::output::{cell, format_time, object_rows, out, print_json, Format, TableView};

const PROJECT_FILE: &str = ".spine-project";

pub fn run(command: ProjectCommand, format: Format, settings: &Settings) -> Result<()> {
    if let ProjectCommand::Use {
        project: None,
        clear: false,
    } = &command
    {
        let current = read_default_project();
        match format {
            Format::Json => print_json(&json!({ "project": current })),
            Format::Table => match current {
                Some(slug) => out(format!("Current workspace project: {slug}")),
                None => out(
                    "No workspace project set. Run 'spine project use <slug-or-id>' to set one.",
                ),
            },
        }
        return Ok(());
    }
    if let ProjectCommand::Use { clear: true, .. } = &command {
        let removed = clear_default_project()?;
        match format {
            Format::Json => print_json(&json!({ "cleared": removed })),
            Format::Table => out(if removed {
                "Cleared the workspace default project (.spine-project)."
            } else {
                "No workspace default project was set."
            }),
        }
        return Ok(());
    }

    let client = api_client(settings)?;
    match command {
        ProjectCommand::List { include_archived } => list(&client, include_archived, format),
        ProjectCommand::Create {
            name,
            name_flag,
            summary,
            context,
            context_file,
            slug,
        } => {
            let final_name = resolve_name(name, name_flag)?;
            let mut body = Map::new();
            body.insert("name".into(), json!(final_name));
            body.insert(
                "summary".into(),
                json!(validate_non_blank(&summary, "--summary", 2000)?),
            );
            if let Some(ctx) = resolve_text_or_file(context, context_file, "--context", 20_000)? {
                body.insert("context".into(), json!(ctx));
            }
            if let Some(raw_slug) = slug {
                body.insert("slug".into(), json!(validate_slug(&raw_slug, "--slug")?));
            }
            let created = sanitize_project(&client.send_json(
                "POST",
                &["v1", "projects"],
                Some(&Value::Object(body)),
            )?);
            show_detail(&created, format, true);
            Ok(())
        }
        ProjectCommand::Info {
            project,
            include_archived,
        } => {
            let project_ref = resolve_project_ref(project.as_deref())?;
            let query: Vec<(&str, &str)> = if include_archived {
                vec![("include_archived", "true")]
            } else {
                vec![]
            };
            let detail =
                sanitize_project(&client.get_json(&["v1", "projects", &project_ref], &query)?);
            show_detail(&detail, format, false);
            Ok(())
        }
        ProjectCommand::Update {
            project,
            name,
            summary,
            context,
            context_file,
            clear_context,
            status,
        } => {
            let mut body = Map::new();
            if let Some(v) = name {
                body.insert(
                    "name".into(),
                    json!(validate_single_line(&v, "--name", 100)?),
                );
            }
            if let Some(v) = summary {
                body.insert(
                    "summary".into(),
                    json!(validate_non_blank(&v, "--summary", 2000)?),
                );
            }
            if clear_context {
                body.insert("context".into(), Value::Null);
            } else if let Some(ctx) =
                resolve_text_or_file(context, context_file, "--context", 20_000)?
            {
                body.insert("context".into(), json!(ctx));
            }
            if let Some(st) = status {
                body.insert("status".into(), json!(st));
            }
            if body.is_empty() {
                return Err(CliError::with_details(
                    "Nothing to update",
                    "Pass at least one of --name, --summary, --context, --context-file, \
                     --clear-context, or --status.",
                ));
            }
            let updated = sanitize_project(&client.send_json(
                "PATCH",
                &["v1", "projects", project.trim()],
                Some(&Value::Object(body)),
            )?);
            show_detail(&updated, format, false);
            Ok(())
        }
        ProjectCommand::Use {
            project: Some(project_ref),
            clear: false,
        } => {
            let detail =
                sanitize_project(&client.get_json(&["v1", "projects", project_ref.trim()], &[])?);
            let slug = cell(detail.get("slug"), project_ref.trim());
            write_default_project(&slug)?;
            match format {
                Format::Json => print_json(&json!({
                    "project": slug,
                    "project_id": detail.get("project_id"),
                    "name": detail.get("name"),
                })),
                Format::Table => out(format!(
                    "Set workspace project to '{slug}' ({}) in {PROJECT_FILE}.",
                    cell(detail.get("name"), "")
                )),
            }
            Ok(())
        }
        ProjectCommand::Use { .. } => unreachable!(),
    }
}

pub(crate) fn read_default_project() -> Option<String> {
    std::fs::read_to_string(PROJECT_FILE)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn write_default_project(slug: &str) -> Result<()> {
    std::fs::write(PROJECT_FILE, format!("{slug}\n")).map_err(|e| {
        CliError::with_details(format!("Could not write {PROJECT_FILE}"), e.to_string())
    })
}

fn clear_default_project() -> Result<bool> {
    if !Path::new(PROJECT_FILE).exists() {
        return Ok(false);
    }
    std::fs::remove_file(PROJECT_FILE).map_err(|e| {
        CliError::with_details(format!("Could not remove {PROJECT_FILE}"), e.to_string())
    })?;
    Ok(true)
}

pub(crate) fn resolve_project_ref(explicit: Option<&str>) -> Result<String> {
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(raw.to_string());
    }
    if let Some(default) = read_default_project() {
        return Ok(default);
    }
    Err(CliError::with_details(
        "Project is required",
        "Pass --project <SLUG_OR_ID> or set a workspace default with 'spine project use <SLUG_OR_ID>'.",
    ))
}

pub(crate) fn validate_slug(raw: &str, flag: &str) -> Result<String> {
    let cleaned = raw.trim().to_ascii_lowercase();
    let valid = !cleaned.is_empty()
        && cleaned.len() <= 120
        && cleaned
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && cleaned.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        });
    if !valid {
        return Err(CliError::with_details(
            format!("Invalid value for {flag}"),
            "Start with a lowercase letter or digit and use only lowercase letters, digits, '.', '_', or '-' (max 120 chars).",
        ));
    }
    Ok(cleaned)
}

pub(crate) fn validate_single_line(raw: &str, flag: &str, max_chars: usize) -> Result<String> {
    let cleaned = raw.replace("\r\n", "\n").trim().to_string();
    if cleaned.is_empty()
        || cleaned.chars().count() > max_chars
        || cleaned.contains('\n')
        || cleaned.contains('\t')
        || cleaned.chars().any(char::is_control)
    {
        return Err(CliError::with_details(
            format!("Invalid value for {flag}"),
            format!("Give a non-empty single line of at most {max_chars} characters."),
        ));
    }
    Ok(cleaned)
}

pub(crate) fn validate_non_blank(raw: &str, flag: &str, max_chars: usize) -> Result<String> {
    let cleaned = raw.replace("\r\n", "\n").trim().to_string();
    if cleaned.is_empty()
        || cleaned.chars().count() > max_chars
        || cleaned
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        return Err(CliError::with_details(
            format!("Invalid value for {flag}"),
            format!("Give 1 to {max_chars} characters of text without control characters."),
        ));
    }
    Ok(cleaned)
}

fn resolve_name(positional: Option<String>, flag: Option<String>) -> Result<String> {
    let raw = positional.or(flag).ok_or_else(|| {
        CliError::with_details(
            "A project needs a name",
            "Pass the project name as an argument or with --name \"...\".",
        )
    })?;
    validate_single_line(&raw, "name", 100)
}

pub(crate) fn resolve_text_or_file(
    inline: Option<String>,
    file: Option<std::path::PathBuf>,
    flag: &str,
    max_chars: usize,
) -> Result<Option<String>> {
    match (inline, file) {
        (Some(text), None) => Ok(Some(validate_non_blank(&text, flag, max_chars)?)),
        (None, Some(path)) => {
            let text = std::fs::read_to_string(&path).map_err(|e| {
                CliError::with_details(
                    format!("Could not read file for {flag}"),
                    format!("{}: {e}", path.display()),
                )
            })?;
            Ok(Some(validate_non_blank(&text, flag, max_chars)?))
        }
        (None, None) => Ok(None),
        (Some(_), Some(_)) => Err(CliError::new(format!(
            "Pass either {flag} or its file option, not both."
        ))),
    }
}

fn list(client: &ApiClient, include_archived: bool, format: Format) -> Result<()> {
    let query: Vec<(&str, &str)> = if include_archived {
        vec![("include_archived", "true")]
    } else {
        vec![]
    };
    let raw = client.get_json(&["v1", "projects"], &query)?;
    let projects: Vec<Value> = object_rows(raw.get("projects"), "the project list")?
        .into_iter()
        .map(|row| sanitize_project(&Value::Object(row)))
        .collect();
    if format == Format::Json {
        print_json(&json!({ "projects": projects }));
        return Ok(());
    }
    let title = match projects.len() {
        0 => "No projects yet. Create one with 'spine project create \"<Name>\" --summary \"...\"'"
            .to_string(),
        count => format!("{count} project(s)"),
    };
    let mut table =
        TableView::new(&["Slug", "Name", "Experiences", "Live", "Status", "Updated"]).titled(title);
    for proj in &projects {
        table.row([
            cell(proj.get("slug"), ""),
            cell(proj.get("name"), ""),
            cell(proj.get("experience_count"), "0"),
            cell(proj.get("live_count"), "0"),
            cell(proj.get("status"), "active"),
            format_time(&cell(proj.get("updated_at"), "")),
        ]);
    }
    table.print();
    Ok(())
}

fn show_detail(project: &Value, format: Format, just_created: bool) {
    if format == Format::Json {
        print_json(project);
        return;
    }
    let slug = cell(project.get("slug"), "");
    let id = cell(project.get("project_id"), "");
    let mut view = TableView::properties(format!("Project {slug} ({id})"));
    view.property("Name", cell(project.get("name"), ""));
    view.property("Summary", cell(project.get("summary"), ""));
    if let Some(ctx) = project
        .get("context")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        view.property("Context", ctx);
    }
    view.property("Status", cell(project.get("status"), "active"));
    view.property(
        "Experiences",
        format!(
            "{} ({} live)",
            cell(project.get("experience_count"), "0"),
            cell(project.get("live_count"), "0")
        ),
    );
    view.property("Updated", format_time(&cell(project.get("updated_at"), "")));
    view.print();

    if just_created {
        out(format!(
            "\nNext: spine experience create \"<Name>\" --project {slug} --brief \"...\""
        ));
        return;
    }

    if let Some(exps) = project.get("experiences").and_then(Value::as_array) {
        let mut table =
            TableView::new(&[
                "Experience ID",
                "Name",
                "Code name",
                "Stage",
                "Live",
                "Summary",
                "Updated",
            ])
                .titled(match exps.len() {
                    0 => format!(
                        "No experiences in {slug} yet. Create one with 'spine experience create --project {slug} --brief \"...\"'"
                    ),
                    n => format!("{n} experience(s)"),
                });
        for exp in exps {
            let stage = cell(exp.get("stage"), "idle");
            let live = if exp.get("served").and_then(Value::as_bool).unwrap_or(false) {
                "Yes"
            } else {
                "No"
            };
            table.row([
                cell(exp.get("experience_id"), ""),
                cell(exp.get("name"), ""),
                cell(exp.get("code_name"), "-"),
                stage_label(&stage).to_string(),
                live.to_string(),
                cell(exp.get("summary"), ""),
                format_time(&cell(exp.get("updated_at"), "")),
            ]);
        }
        table.print();
    }
}
