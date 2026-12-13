//! `spine checkpoint`: list, inspect, share, expire, download and delete
//! the checkpoints of training runs. These commands talk to the training
//! engine's part of the API, described in `docs/api.md`.

use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use serde::Deserialize;
use serde_json::{json, Value};
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};

use crate::cli::CheckpointCommand;
use crate::commands::{api_client, engine_error, poll_until_ready, Poll, JOB_WAIT_LIMIT};
use crate::config::Settings;
use crate::download::fetch_to_file;
use crate::error::{CliError, Result};
use crate::http::{decode, download_agent, ApiClient};
use crate::output::{format_size, format_time, note, out, print_json, yes_no, Format, TableView};
use crate::paths::{CheckpointKind, CheckpointPath};
use crate::prompt::confirm;
use crate::timeutil::parse_instant;

/// The largest page the listing asks for.
const PAGE_SIZE: u64 = 1000;
const DELETE_WORKERS: usize = 8;
/// Download links are renewed when they are this close to expiring.
const RENEW_LINKS_BEFORE_EXPIRY: Duration = Duration::minutes(5);

pub fn run(command: CheckpointCommand, format: Format, settings: &Settings) -> Result<()> {
    match command {
        CheckpointCommand::List { run_id, limit } => {
            list(run_id.as_deref(), limit, format, settings)
        }
        CheckpointCommand::Info { checkpoint_path } => info(&checkpoint_path, format, settings),
        CheckpointCommand::Publish { checkpoint_path } => {
            set_public(&checkpoint_path, true, format, settings)
        }
        CheckpointCommand::Unpublish { checkpoint_path } => {
            set_public(&checkpoint_path, false, format, settings)
        }
        CheckpointCommand::SetTtl {
            checkpoint_path,
            ttl,
            remove: _,
        } => set_ttl(&checkpoint_path, ttl, format, settings),
        CheckpointCommand::Delete {
            checkpoint_paths,
            run_id,
            checkpoint_type,
            before,
            after,
            yes,
        } => delete(
            DeleteRequest {
                paths: checkpoint_paths,
                run_id,
                kind: checkpoint_type,
                before,
                after,
                yes,
            },
            format,
            settings,
        ),
        CheckpointCommand::Download {
            checkpoint_path,
            output,
            force,
        } => download(&checkpoint_path, output, force, format, settings),
    }
}

/// A checkpoint as the API describes it (see `docs/api.md`).
#[derive(Debug, Clone, Deserialize)]
struct Checkpoint {
    checkpoint_id: String,
    checkpoint_type: String,
    spine_path: String,
    created_at: String,
    #[serde(default)]
    training_run_id: Option<String>,
    #[serde(default)]
    size_bytes: Option<u64>,
    #[serde(default)]
    public: bool,
    #[serde(default)]
    expires_at: Option<String>,
    #[serde(default)]
    base_model: Option<String>,
}

const PUBLIC_CHECKPOINT_FIELDS: &[&str] = &[
    "checkpoint_id",
    "checkpoint_type",
    "spine_path",
    "training_run_id",
    "created_at",
    "size_bytes",
    "public",
    "expires_at",
    "base_model",
];

fn sanitize_checkpoint(value: &Value) -> Value {
    let Some(map) = value.as_object() else {
        return value.clone();
    };
    let mut clean = serde_json::Map::new();
    for key in PUBLIC_CHECKPOINT_FIELDS {
        if let Some(v) = map.get(*key) {
            clean.insert((*key).to_string(), v.clone());
        }
    }
    Value::Object(clean)
}

impl Checkpoint {
    fn size(&self) -> String {
        self.size_bytes
            .map(format_size)
            .unwrap_or_else(|| "-".into())
    }

    fn expires(&self) -> String {
        self.expires_at
            .as_deref()
            .map(format_time)
            .unwrap_or_else(|| "never".into())
    }
}

fn checkpoints_in(response: &Value) -> Result<(Vec<Value>, Vec<Checkpoint>)> {
    let raw = response
        .get("checkpoints")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| {
            CliError::with_details(
                "The server returned an unexpected response",
                "the checkpoint list: no 'checkpoints' list",
            )
        })?;
    let parsed = raw
        .iter()
        .map(|item| decode(item, "a checkpoint"))
        .collect::<Result<Vec<Checkpoint>>>()?;
    Ok((raw, parsed))
}

fn run_checkpoints(client: &ApiClient, run_id: &str) -> Result<(Vec<Value>, Vec<Checkpoint>)> {
    let response = client
        .get_json(&["v1", "training_runs", run_id, "checkpoints"], &[])
        .map_err(engine_error)?;
    checkpoints_in(&response)
}

fn list(run_id: Option<&str>, limit: u64, format: Format, settings: &Settings) -> Result<()> {
    let client = api_client(settings)?;
    let (raw, checkpoints, total) = match run_id {
        // One run's checkpoints come in a single, unpaged answer.
        Some(run_id) => {
            let (raw, checkpoints) = run_checkpoints(&client, run_id)?;
            (raw, checkpoints, None)
        }
        None => {
            let (raw, checkpoints, total) = all_checkpoints(&client, limit)?;
            (raw, checkpoints, Some(total))
        }
    };

    if format == Format::Json {
        let mut document = serde_json::Map::new();
        if let Some(run_id) = run_id {
            document.insert("run_id".into(), json!(run_id));
        }
        document.insert(
            "checkpoints".into(),
            Value::Array(raw.iter().map(sanitize_checkpoint).collect()),
        );
        if let Some(total) = total {
            document.insert("total_count".into(), json!(total));
        }
        print_json(&Value::Object(document));
        return Ok(());
    }

    let scope = run_id
        .map(|id| format!(" for run {id}"))
        .unwrap_or_default();
    let mut title = match checkpoints.len() {
        0 => format!("No checkpoints found{scope}"),
        count => format!("{count} checkpoint(s){scope}"),
    };
    if let Some(total) = total {
        let shown = checkpoints.len() as u64;
        if total > shown {
            title.push_str(&format!(
                " ({} more not shown; raise --limit, or use --limit 0 for all)",
                total - shown
            ));
        }
    }
    let mut view = TableView::new(&[
        "Checkpoint ID",
        "Type",
        "Size",
        "Public",
        "Created",
        "Expires",
        "Path",
    ])
    .titled(title);
    for checkpoint in &checkpoints {
        view.row([
            checkpoint.checkpoint_id.clone(),
            checkpoint.checkpoint_type.clone(),
            checkpoint.size(),
            yes_no(checkpoint.public).to_string(),
            format_time(&checkpoint.created_at),
            checkpoint.expires(),
            checkpoint.spine_path.clone(),
        ]);
    }
    view.print();
    Ok(())
}

/// Page through `GET /v1/checkpoints` until `limit` checkpoints are
/// collected (`0` means all). Returns them with the total the server
/// reports.
fn all_checkpoints(client: &ApiClient, limit: u64) -> Result<(Vec<Value>, Vec<Checkpoint>, u64)> {
    let mut raw: Vec<Value> = Vec::new();
    let mut checkpoints: Vec<Checkpoint> = Vec::new();
    let mut total: Option<u64> = None;
    loop {
        let collected = raw.len() as u64;
        let wanted = match (limit, total) {
            (0, Some(total)) => total,
            (0, None) => u64::MAX,
            (limit, Some(total)) => limit.min(total),
            (limit, None) => limit,
        };
        if collected >= wanted {
            break;
        }
        let page_size = (wanted - collected).min(PAGE_SIZE).to_string();
        let offset = collected.to_string();
        let response = client
            .get_json(
                &["v1", "checkpoints"],
                &[("limit", &page_size), ("offset", &offset)],
            )
            .map_err(engine_error)?;
        let (page_raw, page) = checkpoints_in(&response)?;
        let reported = response
            .get("cursor")
            .and_then(|cursor| cursor.get("total_count"))
            .and_then(Value::as_u64);
        let received = page.len() as u64;
        raw.extend(page_raw);
        checkpoints.extend(page);
        // Without a cursor the answer is taken to be complete.
        total = Some(reported.unwrap_or(raw.len() as u64));
        if received == 0 {
            break;
        }
    }
    let total = total.unwrap_or(0).max(raw.len() as u64);
    Ok((raw, checkpoints, total))
}

fn info(checkpoint_path: &str, format: Format, settings: &Settings) -> Result<()> {
    let path: CheckpointPath = checkpoint_path.parse()?;
    let response = api_client(settings)?
        .get_json(&path.api_segments(&[]), &[])
        .map_err(engine_error)?;
    let checkpoint: Checkpoint = decode(&response, "the checkpoint")?;
    if format == Format::Json {
        print_json(&sanitize_checkpoint(&response));
        return Ok(());
    }
    let mut view = TableView::properties(format!("Checkpoint: {}", checkpoint.checkpoint_id));
    view.property("Path", checkpoint.spine_path.clone());
    view.property("Checkpoint ID", checkpoint.checkpoint_id.clone());
    view.property("Type", checkpoint.checkpoint_type.clone());
    view.property(
        "Training run",
        checkpoint
            .training_run_id
            .clone()
            .unwrap_or_else(|| path.run_id.clone()),
    );
    view.property(
        "Base model",
        checkpoint.base_model.clone().unwrap_or_else(|| "-".into()),
    );
    view.property("Size", checkpoint.size());
    view.property("Public", yes_no(checkpoint.public));
    view.property("Created", format_time(&checkpoint.created_at));
    view.property("Expires", checkpoint.expires());
    view.print();
    Ok(())
}

fn set_public(
    checkpoint_path: &str,
    public: bool,
    format: Format,
    settings: &Settings,
) -> Result<()> {
    let path: CheckpointPath = checkpoint_path.parse()?;
    let method = if public { "POST" } else { "DELETE" };
    api_client(settings)?
        .send(method, &path.api_segments(&["publish"]), None)
        .map_err(engine_error)?;
    match format {
        Format::Json => print_json(&json!({"spine_path": path.to_string(), "public": public})),
        Format::Table if public => out(format!(
            "Published {path}. Anyone who has the path can use it."
        )),
        Format::Table => out(format!("Unpublished {path}. It is private again.")),
    }
    Ok(())
}

fn set_ttl(
    checkpoint_path: &str,
    ttl: Option<u64>,
    format: Format,
    settings: &Settings,
) -> Result<()> {
    let path: CheckpointPath = checkpoint_path.parse()?;
    api_client(settings)?
        .send(
            "PUT",
            &path.api_segments(&["ttl"]),
            Some(&json!({"ttl_seconds": ttl})),
        )
        .map_err(engine_error)?;
    match (format, ttl) {
        (Format::Json, _) => {
            print_json(&json!({"spine_path": path.to_string(), "ttl_seconds": ttl}))
        }
        (Format::Table, Some(seconds)) => {
            out(format!("{path} now expires {seconds} seconds from now."))
        }
        (Format::Table, None) => out(format!("{path} no longer expires.")),
    }
    Ok(())
}

struct DeleteRequest {
    paths: Vec<String>,
    run_id: Option<String>,
    kind: Option<CheckpointKind>,
    before: Option<String>,
    after: Option<String>,
    yes: bool,
}

fn delete(request: DeleteRequest, format: Format, settings: &Settings) -> Result<()> {
    let parse_filter = |name: &str, raw: &Option<String>| {
        raw.as_deref()
            .map(|raw| {
                parse_instant(raw)
                    .map_err(|reason| CliError::with_details(format!("Invalid {name}"), reason))
            })
            .transpose()
    };
    let before = parse_filter("--before", &request.before)?;
    let after = parse_filter("--after", &request.after)?;
    let explicit = request
        .paths
        .iter()
        .map(|raw| raw.parse())
        .collect::<Result<Vec<CheckpointPath>>>()?;

    let client = api_client(settings)?;
    let (targets, summary): (Vec<CheckpointPath>, Vec<String>) = match &request.run_id {
        Some(run_id) => {
            let (_, checkpoints) = run_checkpoints(&client, run_id)?;
            let selected = filter_checkpoints(checkpoints, request.kind, before, after)?;
            if selected.is_empty() {
                out(format!("No checkpoints of run {run_id} match."));
                return Ok(());
            }
            let targets = selected
                .iter()
                .map(|checkpoint| checkpoint.spine_path.parse())
                .collect::<Result<Vec<CheckpointPath>>>()?;
            let summary = selected
                .iter()
                .map(|checkpoint| {
                    format!(
                        "{} ({}, created {})",
                        checkpoint.spine_path,
                        checkpoint.size(),
                        format_time(&checkpoint.created_at)
                    )
                })
                .collect();
            (targets, summary)
        }
        None => {
            let summary = explicit.iter().map(ToString::to_string).collect();
            (explicit, summary)
        }
    };

    if !request.yes {
        note(format!("Will delete {} checkpoint(s):", targets.len()));
        for line in &summary {
            note(format!("  - {line}"));
        }
        note("This is permanent and cannot be undone.");
        if !confirm(&format!("Delete {} checkpoint(s)?", targets.len())) {
            note("Nothing was deleted.");
            return Ok(());
        }
    }

    let failures = delete_all(&client, &targets);
    let deleted = targets.len() - failures.len();
    match format {
        Format::Json => print_json(&json!({
            "deleted_count": deleted,
            "failed": failures
                .iter()
                .map(|(path, error)| json!({"spine_path": path, "error": error}))
                .collect::<Vec<_>>(),
        })),
        Format::Table => {
            out(format!("Deleted {deleted} checkpoint(s)"));
            if !failures.is_empty() {
                out(format!(
                    "Failed to delete {} checkpoint(s):",
                    failures.len()
                ));
                for (path, error) in &failures {
                    out(format!("  - {path}: {error}"));
                }
            }
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(CliError::new(format!(
            "{} of {} checkpoint(s) could not be deleted",
            failures.len(),
            targets.len()
        )))
    }
}

fn filter_checkpoints(
    checkpoints: Vec<Checkpoint>,
    kind: Option<CheckpointKind>,
    before: Option<OffsetDateTime>,
    after: Option<OffsetDateTime>,
) -> Result<Vec<Checkpoint>> {
    let mut selected = Vec::new();
    for checkpoint in checkpoints {
        if let Some(kind) = kind {
            if checkpoint.checkpoint_type != kind.api_type() {
                continue;
            }
        }
        if before.is_some() || after.is_some() {
            // A date filter must never guess: an unreadable creation time
            // stops the command instead of deleting or skipping silently.
            let created =
                OffsetDateTime::parse(&checkpoint.created_at, &Rfc3339).map_err(|_| {
                    CliError::with_details(
                        "The server returned an unexpected response",
                        format!(
                            "checkpoint {} has the creation time '{}', which is not RFC 3339",
                            checkpoint.spine_path, checkpoint.created_at
                        ),
                    )
                })?;
            if before.is_some_and(|before| created >= before)
                || after.is_some_and(|after| created <= after)
            {
                continue;
            }
        }
        selected.push(checkpoint);
    }
    Ok(selected)
}

/// Delete the checkpoints with a few requests in flight at a time. Returns
/// the failures as (path, reason), in the order of `targets`.
fn delete_all(client: &ApiClient, targets: &[CheckpointPath]) -> Vec<(String, String)> {
    let next = AtomicUsize::new(0);
    let failures: Mutex<Vec<(usize, String, String)>> = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..DELETE_WORKERS.min(targets.len()) {
            scope.spawn(|| loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(target) = targets.get(index) else {
                    break;
                };
                if let Err(error) = client.send("DELETE", &target.api_segments(&[]), None) {
                    failures
                        .lock()
                        .expect("no worker panics while holding the lock")
                        .push((index, target.to_string(), error.summary()));
                }
            });
        }
    });
    let mut failures = failures.into_inner().expect("all workers have finished");
    failures.sort_by_key(|(index, _, _)| *index);
    failures
        .into_iter()
        .map(|(_, path, reason)| (path, reason))
        .collect()
}

/// `GET .../files`: the files of a checkpoint as download links.
#[derive(Debug, Deserialize)]
struct FileManifest {
    status: String,
    #[serde(default)]
    files: Vec<ManifestFile>,
    #[serde(default)]
    expires_at: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ManifestFile {
    path: String,
    url: String,
}

impl FileManifest {
    fn expires_soon(&self) -> bool {
        self.expires_at
            .as_deref()
            .and_then(|raw| OffsetDateTime::parse(raw, &Rfc3339).ok())
            .is_some_and(|expires| OffsetDateTime::now_utc() >= expires - RENEW_LINKS_BEFORE_EXPIRY)
    }
}

fn download(
    checkpoint_path: &str,
    output: Option<PathBuf>,
    force: bool,
    format: Format,
    settings: &Settings,
) -> Result<()> {
    let path: CheckpointPath = checkpoint_path.parse()?;
    let io_error = |what: &str, at: &Path, e: std::io::Error| {
        CliError::with_details(what.to_string(), format!("{}: {e}", at.display()))
    };
    let parent = output.unwrap_or_else(|| PathBuf::from("."));
    let target = parent.join(path.directory_name());
    if target.exists() && !force {
        return Err(CliError::with_details(
            format!("The target directory already exists: {}", target.display()),
            "Use --force to replace it, or choose another directory with --output.",
        ));
    }

    let client = api_client(settings)?;
    let manifest = fetch_manifest(&client, &path, settings, format == Format::Table)?;
    if manifest.files.is_empty() {
        return Err(CliError::new(format!(
            "The checkpoint has no files: {path}"
        )));
    }
    // Every file must land inside the target directory.
    let relative: Vec<PathBuf> = manifest
        .files
        .iter()
        .map(|file| safe_relative_path(&file.path))
        .collect::<Result<_>>()?;

    if target.exists() {
        std::fs::remove_dir_all(&target)
            .map_err(|e| io_error("Could not replace the target directory", &target, e))?;
    }
    std::fs::create_dir_all(&target)
        .map_err(|e| io_error("Could not create the target directory", &target, e))?;

    let outcome = download_files(
        &client, &path, manifest, &relative, &target, settings, format,
    );
    let total = match outcome {
        Ok(total) => total,
        Err(error) => {
            // Leave nothing half downloaded behind.
            let _ = std::fs::remove_dir_all(&target);
            return Err(error);
        }
    };

    let shown = target.display().to_string();
    match format {
        Format::Json => print_json(&json!({
            "spine_path": path.to_string(),
            "destination": shown,
            "file_count": relative.len(),
            "file_size_bytes": total,
        })),
        Format::Table => {
            let mut view = TableView::properties(format!("Checkpoint download: {path}"));
            view.property("Path", path.to_string());
            view.property("Files", relative.len().to_string());
            view.property("Total size", format_size(total));
            view.property("Downloaded to", shown);
            view.print();
        }
    }
    Ok(())
}

fn download_files(
    client: &ApiClient,
    path: &CheckpointPath,
    mut manifest: FileManifest,
    relative: &[PathBuf],
    target: &Path,
    settings: &Settings,
    format: Format,
) -> Result<u64> {
    let agent = download_agent();
    let names: Vec<String> = manifest
        .files
        .iter()
        .map(|file| file.path.clone())
        .collect();
    let mut total = 0;
    for (name, relative) in names.iter().zip(relative) {
        if manifest.expires_soon() {
            manifest = fetch_manifest(client, path, settings, false)?;
        }
        let url = manifest
            .files
            .iter()
            .find(|file| &file.path == name)
            .map(|file| file.url.clone())
            .ok_or_else(|| {
                CliError::with_details(
                    "The server returned an unexpected response",
                    format!("the renewed file list no longer has '{name}'"),
                )
            })?;
        let destination = target.join(relative);
        if let Some(directory) = destination.parent() {
            std::fs::create_dir_all(directory).map_err(|e| {
                CliError::with_details(
                    "Could not create a directory for the checkpoint",
                    format!("{}: {e}", directory.display()),
                )
            })?;
        }
        total += fetch_to_file(&agent, &url, &destination, name, format == Format::Table)?;
    }
    Ok(total)
}

/// Ask for the checkpoint's files until the server has them ready.
fn fetch_manifest(
    client: &ApiClient,
    path: &CheckpointPath,
    settings: &Settings,
    announce: bool,
) -> Result<FileManifest> {
    let segments = path.api_segments(&["files"]);
    poll_until_ready(
        settings.poll_interval,
        JOB_WAIT_LIMIT,
        "the checkpoint files",
        || {
            let response = client.get_json(&segments, &[]).map_err(engine_error)?;
            let manifest: FileManifest = decode(&response, "the checkpoint files")?;
            match manifest.status.as_str() {
                "ready" => Ok(Poll::Ready(manifest)),
                "pending" => Ok(Poll::Pending),
                "failed" => Err(CliError::with_details(
                    format!("The server could not prepare {path} for download"),
                    manifest
                        .error
                        .unwrap_or_else(|| "The server gave no reason.".into()),
                )),
                other => Err(CliError::with_details(
                    "The server returned an unexpected response",
                    format!("unknown status '{other}' for the checkpoint files"),
                )),
            }
        },
        || {
            if announce {
                note(format!(
                    "Preparing {path} for download (this can take a while)..."
                ));
            }
        },
    )
}

/// A file path from the server, checked to stay inside the download
/// directory: relative, with no `..` and no root.
fn safe_relative_path(raw: &str) -> Result<PathBuf> {
    let unsafe_path = || {
        CliError::with_details(
            format!("Unsafe file path in the checkpoint: {raw}"),
            "The file list may be corrupted or malicious. Nothing was downloaded.",
        )
    };
    if raw.is_empty() || raw.contains('\\') || raw.contains('\0') {
        return Err(unsafe_path());
    }
    let path = Path::new(raw);
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            _ => return Err(unsafe_path()),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(unsafe_path());
    }
    Ok(clean)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkpoint(path: &str, kind: &str, created_at: &str) -> Checkpoint {
        decode(
            &json!({
                "checkpoint_id": path.split_once("//").unwrap().1.split_once('/').unwrap().1,
                "checkpoint_type": kind,
                "spine_path": path,
                "created_at": created_at,
            }),
            "test",
        )
        .unwrap()
    }

    fn sample() -> Vec<Checkpoint> {
        vec![
            checkpoint("spine://r/weights/1", "training", "2026-01-01T00:00:00Z"),
            checkpoint(
                "spine://r/sampler_weights/1",
                "sampler",
                "2026-01-02T00:00:00Z",
            ),
            checkpoint("spine://r/weights/2", "training", "2026-01-03T00:00:00Z"),
        ]
    }

    fn paths(checkpoints: &[Checkpoint]) -> Vec<&str> {
        checkpoints.iter().map(|c| c.spine_path.as_str()).collect()
    }

    #[test]
    fn filters_by_kind() {
        let selected =
            filter_checkpoints(sample(), Some(CheckpointKind::Sampler), None, None).unwrap();
        assert_eq!(paths(&selected), ["spine://r/sampler_weights/1"]);
    }

    #[test]
    fn date_filters_are_exclusive_at_both_ends() {
        let before = parse_instant("2026-01-03").unwrap();
        let after = parse_instant("2026-01-01").unwrap();
        let selected = filter_checkpoints(sample(), None, Some(before), Some(after)).unwrap();
        assert_eq!(paths(&selected), ["spine://r/sampler_weights/1"]);
    }

    #[test]
    fn a_date_filter_refuses_an_unreadable_creation_time() {
        let odd = vec![checkpoint("spine://r/weights/1", "training", "last week")];
        let before = parse_instant("2026-01-03").unwrap();
        assert!(filter_checkpoints(odd.clone(), None, Some(before), None).is_err());
        // Without a date filter the creation time is not needed.
        assert_eq!(filter_checkpoints(odd, None, None, None).unwrap().len(), 1);
    }

    #[test]
    fn file_paths_must_stay_inside_the_target() {
        assert_eq!(
            safe_relative_path("adapter/model.bin").unwrap(),
            PathBuf::from("adapter").join("model.bin")
        );
        assert!(safe_relative_path("./a.bin").is_err());
        for bad in ["", "/etc/passwd", "../x", "a/../../x", "a\\b", "."] {
            assert!(safe_relative_path(bad).is_err(), "{bad}");
        }
    }
}
