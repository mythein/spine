//! `spine github`: connect GitHub organizations, switch active orgs, sync and select
//! repositories backed by the shared Mythein backend source of truth.

use std::collections::{BTreeMap, HashSet};
use std::io::IsTerminal;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::cli::{GithubCommand, GithubOrgsCommand};
use crate::commands::{api_client, poll_until_ready, Poll};
use crate::config::Settings;
use crate::error::{CliError, Result};
use crate::http::{decode, ApiClient};
use crate::output::{note, out, print_json, Format, TableView};
use crate::prompt;

pub const BOT_LOGIN: &str = "mythein[bot]";
pub const BOT_ID: u64 = 370_317_400;
pub const BOT_EMAIL: &str = "370317400+mythein[bot]@users.noreply.github.com";
pub const COAUTHOR_TRAILER: &str =
    "Co-authored-by: mythein[bot] <370317400+mythein[bot]@users.noreply.github.com>";

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct GitHubInstallation {
    pub installation_id: u64,
    pub account_id: u64,
    pub account_login: String,
    pub account_type: String,
    #[serde(default)]
    pub account_avatar_url: Option<String>,
    pub manage_url: String,
    #[serde(default)]
    pub repository_selection: String,
    #[serde(default)]
    pub permissions: BTreeMap<String, String>,
    #[serde(default)]
    pub suspended_at: Option<String>,
    #[serde(default)]
    pub is_active: bool,
    #[serde(default)]
    pub repo_count: usize,
    #[serde(default)]
    pub selected_repo_count: usize,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct GitHubRepository {
    pub repo_id: u64,
    pub installation_id: u64,
    pub full_name: String,
    pub name: String,
    pub owner_login: String,
    #[serde(default)]
    pub default_branch: String,
    #[serde(default)]
    pub private: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub is_selected: bool,
    #[serde(default)]
    pub synced_at: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct GitHubStatus {
    pub configured: bool,
    pub connected: bool,
    #[serde(default)]
    pub app_slug: String,
    #[serde(default)]
    pub bot_login: String,
    #[serde(default)]
    pub bot_id: u64,
    #[serde(default)]
    pub bot_email: String,
    #[serde(default)]
    pub coauthor_trailer: String,
    #[serde(default)]
    pub install_url: String,
    #[serde(default)]
    pub installations: Vec<GitHubInstallation>,
    #[serde(default)]
    pub active_installation_id: Option<u64>,
    #[serde(default)]
    pub selected_repo_count: usize,
    #[serde(default)]
    pub selected_repos: Vec<GitHubRepository>,
}

impl GitHubStatus {
    pub fn active_installation(&self) -> Option<&GitHubInstallation> {
        self.active_installation_id
            .and_then(|id| {
                self.installations
                    .iter()
                    .find(|inst| inst.installation_id == id)
            })
            .or_else(|| self.installations.iter().find(|inst| inst.is_active))
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct ConnectStart {
    pub state: String,
    pub install_url: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct ConnectPoll {
    pub status: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub redirect_to: Option<String>,
    #[serde(default)]
    pub installation: Option<GitHubInstallation>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct ReposList {
    pub installation: GitHubInstallation,
    pub manage_url: String,
    #[serde(default)]
    pub repos: Vec<GitHubRepository>,
    #[serde(default)]
    pub total_count: usize,
    #[serde(default)]
    pub selected_count: usize,
    #[serde(default)]
    pub synced_at: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct SelectionResult {
    pub installation: GitHubInstallation,
    #[serde(default)]
    pub selected_repo_ids: Vec<u64>,
    #[serde(default)]
    pub selected_repos: Vec<GitHubRepository>,
    #[serde(default)]
    pub selected_count: usize,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct ActivateResult {
    pub installation: GitHubInstallation,
    pub active_installation_id: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct DisconnectResult {
    pub disconnected_installation_id: u64,
    #[serde(default)]
    pub active_installation_id: Option<u64>,
    pub connected: bool,
}

pub fn run(command: GithubCommand, format: Format, settings: &Settings) -> Result<()> {
    match command {
        GithubCommand::Connect {
            no_browser,
            timeout,
        } => connect(no_browser, timeout, format, settings),
        GithubCommand::Status => status(format, settings),
        GithubCommand::Orgs { action } => match action {
            None | Some(GithubOrgsCommand::List) => list_orgs(format, settings),
            Some(GithubOrgsCommand::Use { org }) => use_org(&org, format, settings),
        },
        GithubCommand::Repos {
            org,
            search,
            selected,
            refresh,
        } => repos(
            org.as_deref(),
            search.as_deref(),
            selected,
            refresh,
            format,
            settings,
        ),
        GithubCommand::Select {
            repos,
            add,
            remove,
            clear,
            org,
        } => select(&repos, add, remove, clear, org.as_deref(), format, settings),
        GithubCommand::Manage { org, no_browser } => {
            manage(org.as_deref(), no_browser, format, settings)
        }
        GithubCommand::Disconnect { org, yes } => disconnect(org.as_deref(), yes, format, settings),
        GithubCommand::Coauthor => {
            match format {
                Format::Json => print_json(&json!({
                    "bot_login": BOT_LOGIN,
                    "bot_id": BOT_ID,
                    "bot_email": BOT_EMAIL,
                    "trailer": COAUTHOR_TRAILER,
                })),
                Format::Table => out(COAUTHOR_TRAILER),
            }
            Ok(())
        }
    }
}

/// Shared API helpers reused by both CLI subcommands and the interactive TUI.
pub fn fetch_status_raw(client: &ApiClient) -> Result<(Value, GitHubStatus)> {
    let raw = client.get_json(&["v1", "github", "status"], &[])?;
    let parsed: GitHubStatus = decode(&raw, "the GitHub status")?;
    Ok((raw, parsed))
}

pub fn start_connect_flow(client: &ApiClient, source: &str) -> Result<ConnectStart> {
    let body = json!({ "source": source });
    let raw = client.send_json("POST", &["v1", "github", "connect"], Some(&body))?;
    decode(&raw, "the GitHub connect response")
}

pub fn poll_connect_flow(client: &ApiClient, state: &str) -> Result<(Value, ConnectPoll)> {
    let raw = client.get_json(&["v1", "github", "connect", state], &[])?;
    let parsed: ConnectPoll = decode(&raw, "the GitHub connect state")?;
    Ok((raw, parsed))
}

pub fn activate_org(client: &ApiClient, installation_id: u64) -> Result<(Value, ActivateResult)> {
    let id = installation_id.to_string();
    let body = json!({ "is_active": true });
    let raw = client.send_json(
        "PATCH",
        &["v1", "github", "installations", &id],
        Some(&body),
    )?;
    let parsed: ActivateResult = decode(&raw, "the GitHub activation response")?;
    Ok((raw, parsed))
}

pub fn disconnect_org(
    client: &ApiClient,
    installation_id: u64,
) -> Result<(Value, DisconnectResult)> {
    let id = installation_id.to_string();
    let raw = client.send_json("DELETE", &["v1", "github", "installations", &id], None)?;
    let parsed: DisconnectResult = decode(&raw, "the GitHub disconnect response")?;
    Ok((raw, parsed))
}

pub fn fetch_repos_raw(
    client: &ApiClient,
    installation_id: Option<u64>,
    search: Option<&str>,
    selected_only: bool,
) -> Result<(Value, ReposList)> {
    let inst_str = installation_id.map(|id| id.to_string());
    let mut query: Vec<(&str, &str)> = Vec::new();
    if let Some(id) = inst_str.as_deref() {
        query.push(("installation_id", id));
    }
    if let Some(q) = search.map(str::trim).filter(|q| !q.is_empty()) {
        query.push(("q", q));
    }
    if selected_only {
        query.push(("selected_only", "true"));
    }
    let raw = client.get_json(&["v1", "github", "repos"], &query)?;
    let parsed: ReposList = decode(&raw, "the GitHub repositories list")?;
    Ok((raw, parsed))
}

pub fn sync_repos_raw(
    client: &ApiClient,
    installation_id: Option<u64>,
) -> Result<(Value, ReposList)> {
    let body = installation_id.map(|id| json!({ "installation_id": id }));
    let raw = client.send_json("POST", &["v1", "github", "repos", "sync"], body.as_ref())?;
    let parsed: ReposList = decode(&raw, "the synced GitHub repositories list")?;
    Ok((raw, parsed))
}

pub fn update_selection_by_ids(
    client: &ApiClient,
    installation_id: Option<u64>,
    repo_ids: &[u64],
) -> Result<(Value, SelectionResult)> {
    let mut body = json!({ "repo_ids": repo_ids });
    if let Some(id) = installation_id {
        body["installation_id"] = json!(id);
    }
    let raw = client.send_json("PUT", &["v1", "github", "repos", "selection"], Some(&body))?;
    let parsed: SelectionResult = decode(&raw, "the GitHub selection response")?;
    Ok((raw, parsed))
}

pub fn update_selection_by_names(
    client: &ApiClient,
    installation_id: Option<u64>,
    full_names: &[String],
) -> Result<(Value, SelectionResult)> {
    let mut body = json!({ "full_names": full_names });
    if let Some(id) = installation_id {
        body["installation_id"] = json!(id);
    }
    let raw = client.send_json("PUT", &["v1", "github", "repos", "selection"], Some(&body))?;
    let parsed: SelectionResult = decode(&raw, "the GitHub selection response")?;
    Ok((raw, parsed))
}

/// Resolve an optional `--org` selector (numeric installation ID or case-insensitive account login)
/// against the connected installations, or fall back to the active installation.
pub fn resolve_installation<'a>(
    status: &'a GitHubStatus,
    org: Option<&str>,
) -> Result<&'a GitHubInstallation> {
    if status.installations.is_empty() {
        return Err(CliError::with_details(
            "No GitHub organization is connected",
            "Run 'spine github connect' to install the Mythein GitHub App.",
        ));
    }
    let Some(selector) = org.map(str::trim).filter(|s| !s.is_empty()) else {
        return status.active_installation().ok_or_else(|| {
            CliError::with_details(
                "No active GitHub organization",
                "Run 'spine github orgs use <org>' to choose one.",
            )
        });
    };
    if let Ok(id) = selector.parse::<u64>() {
        if let Some(found) = status
            .installations
            .iter()
            .find(|inst| inst.installation_id == id)
        {
            return Ok(found);
        }
    }
    if let Some(found) = status
        .installations
        .iter()
        .find(|inst| inst.account_login.eq_ignore_ascii_case(selector))
    {
        return Ok(found);
    }
    let available: Vec<&str> = status
        .installations
        .iter()
        .map(|inst| inst.account_login.as_str())
        .collect();
    Err(CliError::with_details(
        format!("GitHub organization '{selector}' is not connected"),
        format!("Connected organizations: {}", available.join(", ")),
    ))
}

fn status(format: Format, settings: &Settings) -> Result<()> {
    let client = api_client(settings)?;
    let (raw, status) = fetch_status_raw(&client)?;
    if format == Format::Json {
        print_json(&raw);
        return Ok(());
    }
    let state_label = if !status.configured {
        "Not configured on server"
    } else if status.connected {
        "Connected"
    } else {
        "Not connected"
    };
    let mut summary = TableView::properties("GitHub");
    summary.property("Status", state_label);
    summary.property(
        "Bot",
        if status.bot_login.is_empty() {
            BOT_LOGIN.to_string()
        } else {
            status.bot_login.clone()
        },
    );
    summary.property(
        "Co-author",
        if status.coauthor_trailer.is_empty() {
            COAUTHOR_TRAILER.to_string()
        } else {
            status.coauthor_trailer.clone()
        },
    );
    if let Some(active) = status.active_installation() {
        summary.property(
            "Active organization",
            format!("{} ({})", active.account_login, active.installation_id),
        );
        summary.property(
            "Selected repositories",
            format!("{} / {}", status.selected_repo_count, active.repo_count),
        );
    } else {
        summary.property("Active organization", "-");
        summary.property("Selected repositories", "0");
    }
    summary.print();

    if !status.installations.is_empty() {
        out("");
        print_installations_table(&status.installations);
    }
    if !status.selected_repos.is_empty() {
        out("");
        let mut selected = TableView::new(&["Repository", "Visibility", "Default branch"])
            .titled("Selected repositories");
        for repo in &status.selected_repos {
            selected.row([
                repo.full_name.clone(),
                visibility_label(repo),
                repo.default_branch.clone(),
            ]);
        }
        selected.print();
    } else if status.configured && !status.connected {
        out("");
        out("Run 'spine github connect' to connect a GitHub organization.");
    }
    Ok(())
}

fn connect(no_browser: bool, timeout_secs: u64, format: Format, settings: &Settings) -> Result<()> {
    let client = api_client(settings)?;
    let started = start_connect_flow(&client, "cli")?;
    let opened = !no_browser && open_browser(&started.install_url);
    if opened {
        note(format!(
            "Opened GitHub App install page in your browser: {}",
            hyperlink(&started.install_url)
        ));
    } else {
        note(format!(
            "Open this URL to install and authorize the Mythein GitHub App:\n{}",
            hyperlink(&started.install_url)
        ));
    }

    let interval = settings.poll_interval.max(Duration::from_millis(10));
    let limit = Duration::from_secs(timeout_secs);
    let (final_raw, final_poll) = poll_until_ready(
        interval,
        limit,
        "GitHub authorization",
        || {
            let (raw, poll) = poll_connect_flow(&client, &started.state)?;
            match poll.status.as_str() {
                "pending" => Ok(Poll::Pending),
                "completed" => Ok(Poll::Ready((raw, poll))),
                "expired" => Err(CliError::with_details(
                    "GitHub connection expired",
                    poll.error
                        .unwrap_or_else(|| "Run 'spine github connect' to start again.".into()),
                )),
                "failed" => Err(CliError::with_details(
                    "GitHub connection failed",
                    poll.error
                        .unwrap_or_else(|| "GitHub authorization did not complete.".into()),
                )),
                other => Err(CliError::new(format!(
                    "Unexpected GitHub connection status: {other}"
                ))),
            }
        },
        || note("Waiting for GitHub authorization to complete..."),
    )?;

    if format == Format::Json {
        print_json(&final_raw);
        return Ok(());
    }
    if let Some(inst) = final_poll.installation {
        out(format!(
            "Connected GitHub organization '{}' ({}, installation {}). Synced {} accessible repo(s).",
            inst.account_login, inst.account_type, inst.installation_id, inst.repo_count
        ));
        out("Run 'spine github repos' to inspect them and 'spine github select <owner/repo>...' to select repos.");
    } else {
        out("Connected GitHub.");
    }
    Ok(())
}

fn list_orgs(format: Format, settings: &Settings) -> Result<()> {
    let client = api_client(settings)?;
    let (raw, status) = fetch_status_raw(&client)?;
    if format == Format::Json {
        print_json(&json!({
            "active_installation_id": status.active_installation_id,
            "installations": raw.get("installations").cloned().unwrap_or_else(|| json!([])),
        }));
        return Ok(());
    }
    if status.installations.is_empty() {
        out("No GitHub organizations connected yet. Run 'spine github connect' to connect one.");
        return Ok(());
    }
    print_installations_table(&status.installations);
    Ok(())
}

fn use_org(selector: &str, format: Format, settings: &Settings) -> Result<()> {
    let client = api_client(settings)?;
    let (_, status) = fetch_status_raw(&client)?;
    let target = resolve_installation(&status, Some(selector))?;
    let (raw, activated) = activate_org(&client, target.installation_id)?;
    if format == Format::Json {
        print_json(&raw);
        return Ok(());
    }
    out(format!(
        "Active GitHub organization set to '{}' ({} selected / {} accessible repos).",
        activated.installation.account_login,
        activated.installation.selected_repo_count,
        activated.installation.repo_count,
    ));
    Ok(())
}

fn repos(
    org: Option<&str>,
    search: Option<&str>,
    selected_only: bool,
    refresh: bool,
    format: Format,
    settings: &Settings,
) -> Result<()> {
    let client = api_client(settings)?;
    let installation_id = if let Some(selector) = org {
        let (_, st) = fetch_status_raw(&client)?;
        Some(resolve_installation(&st, Some(selector))?.installation_id)
    } else {
        None
    };

    let (raw, list) = if refresh {
        note("Syncing repositories from GitHub...");
        let synced = sync_repos_raw(&client, installation_id)?;
        if search.is_some() || selected_only {
            fetch_repos_raw(
                &client,
                Some(synced.1.installation.installation_id),
                search,
                selected_only,
            )?
        } else {
            synced
        }
    } else {
        fetch_repos_raw(&client, installation_id, search, selected_only)?
    };

    if format == Format::Json {
        print_json(&raw);
        return Ok(());
    }
    let title = format!(
        "{} · {} selected / {} accessible",
        list.installation.account_login, list.selected_count, list.total_count
    );
    let mut table =
        TableView::new(&["Selected", "Repository", "Visibility", "Default branch"]).titled(title);
    for repo in &list.repos {
        table.row([
            if repo.is_selected { "✓" } else { "·" }.to_string(),
            repo.full_name.clone(),
            visibility_label(repo),
            repo.default_branch.clone(),
        ]);
    }
    table.print();
    if list.repos.is_empty() {
        if search.is_some() || selected_only {
            out("No repositories match that filter.");
        } else {
            out(format!(
                "No accessible repositories. Manage app permissions here: {}",
                hyperlink(&list.manage_url)
            ));
        }
    }
    Ok(())
}

fn select(
    inputs: &[String],
    add: bool,
    remove: bool,
    clear: bool,
    org: Option<&str>,
    format: Format,
    settings: &Settings,
) -> Result<()> {
    let client = api_client(settings)?;
    let installation_id = if let Some(selector) = org {
        let (_, st) = fetch_status_raw(&client)?;
        Some(resolve_installation(&st, Some(selector))?.installation_id)
    } else {
        None
    };

    let (raw, updated) = if clear {
        update_selection_by_names(&client, installation_id, &[])?
    } else {
        let (_, listed) = fetch_repos_raw(&client, installation_id, None, false)?;
        let resolved_targets = resolve_repo_names(&listed.repos, inputs)?;
        let final_names = compute_selection(&listed.repos, &resolved_targets, add, remove);
        update_selection_by_names(
            &client,
            Some(listed.installation.installation_id),
            &final_names,
        )?
    };

    if format == Format::Json {
        print_json(&raw);
        return Ok(());
    }
    if updated.selected_repos.is_empty() {
        out(format!(
            "Cleared selected repositories for '{}'.",
            updated.installation.account_login
        ));
        return Ok(());
    }
    let names: Vec<&str> = updated
        .selected_repos
        .iter()
        .map(|r| r.full_name.as_str())
        .collect();
    out(format!(
        "Selected {} repo(s) for '{}': {}",
        updated.selected_count,
        updated.installation.account_login,
        names.join(", ")
    ));
    Ok(())
}

/// Resolve each user input (`owner/repo` or short `repo` name) against the installation's repo list.
pub fn resolve_repo_names(
    available: &[GitHubRepository],
    inputs: &[String],
) -> Result<Vec<String>> {
    let mut resolved = Vec::with_capacity(inputs.len());
    let mut seen = HashSet::new();
    for raw in inputs {
        let needle = raw.trim();
        if needle.is_empty() {
            continue;
        }
        let matched = if needle.contains('/') {
            available
                .iter()
                .find(|r| r.full_name.eq_ignore_ascii_case(needle))
                .map(|r| r.full_name.clone())
        } else {
            let short_matches: Vec<&GitHubRepository> = available
                .iter()
                .filter(|r| r.name.eq_ignore_ascii_case(needle))
                .collect();
            match short_matches.as_slice() {
                [only] => Some(only.full_name.clone()),
                [] => None,
                many => {
                    let choices: Vec<&str> = many.iter().map(|r| r.full_name.as_str()).collect();
                    return Err(CliError::with_details(
                        format!("Repository name '{needle}' is ambiguous"),
                        format!("Specify one of: {}", choices.join(", ")),
                    ));
                }
            }
        };
        let Some(full_name) = matched else {
            return Err(CliError::with_details(
                format!("Repository '{needle}' is not accessible in this GitHub organization"),
                "Run 'spine github repos --refresh' to see accessible repositories.",
            ));
        };
        if seen.insert(full_name.to_ascii_lowercase()) {
            resolved.push(full_name);
        }
    }
    Ok(resolved)
}

/// Compute the target full-name list for replace, `--add`, or `--remove`.
pub fn compute_selection(
    available: &[GitHubRepository],
    targets: &[String],
    add: bool,
    remove: bool,
) -> Vec<String> {
    if !add && !remove {
        return targets.to_vec();
    }
    let target_set: HashSet<String> = targets.iter().map(|s| s.to_ascii_lowercase()).collect();
    let mut result: Vec<String> = available
        .iter()
        .filter(|repo| {
            let key = repo.full_name.to_ascii_lowercase();
            if add {
                repo.is_selected || target_set.contains(&key)
            } else {
                repo.is_selected && !target_set.contains(&key)
            }
        })
        .map(|repo| repo.full_name.clone())
        .collect();
    result.sort_by_key(|name| name.to_ascii_lowercase());
    result
}

fn manage(org: Option<&str>, no_browser: bool, format: Format, settings: &Settings) -> Result<()> {
    let client = api_client(settings)?;
    let (_, status) = fetch_status_raw(&client)?;
    let target = resolve_installation(&status, org)?;
    if format == Format::Json {
        print_json(&json!({
            "installation_id": target.installation_id,
            "account_login": target.account_login,
            "manage_url": target.manage_url,
        }));
        return Ok(());
    }
    let opened = !no_browser && open_browser(&target.manage_url);
    if opened {
        out(format!(
            "Opened GitHub App settings for '{}': {}",
            target.account_login,
            hyperlink(&target.manage_url)
        ));
    } else {
        out(format!(
            "Manage GitHub App permissions for '{}': {}",
            target.account_login,
            hyperlink(&target.manage_url)
        ));
    }
    Ok(())
}

fn disconnect(org: Option<&str>, yes: bool, format: Format, settings: &Settings) -> Result<()> {
    let client = api_client(settings)?;
    let (_, status) = fetch_status_raw(&client)?;
    let target = resolve_installation(&status, org)?;
    if !yes {
        note(format!(
            "Will disconnect GitHub organization '{}' (installation {}) from Mythein and clear its {} selected repo(s).",
            target.account_login, target.installation_id, target.selected_repo_count
        ));
        if !prompt::confirm(&format!(
            "Disconnect '{}' from Mythein?",
            target.account_login
        )) {
            note("Nothing was disconnected.");
            return Ok(());
        }
    }
    let (raw, result) = disconnect_org(&client, target.installation_id)?;
    if format == Format::Json {
        print_json(&raw);
        return Ok(());
    }
    if let Some(next_id) = result.active_installation_id {
        let next_name = status
            .installations
            .iter()
            .find(|i| i.installation_id == next_id)
            .map(|i| i.account_login.as_str())
            .unwrap_or("another organization");
        out(format!(
            "Disconnected '{}'. Active GitHub organization is now '{}' ({next_id}).",
            target.account_login, next_name
        ));
    } else {
        out(format!(
            "Disconnected '{}'. No GitHub organization is connected.",
            target.account_login
        ));
    }
    Ok(())
}

fn print_installations_table(installations: &[GitHubInstallation]) {
    let mut table = TableView::new(&[
        "Active",
        "Organization",
        "Type",
        "Installation ID",
        "Repos",
        "State",
    ])
    .titled("Connected GitHub organizations");
    for inst in installations {
        let state = if inst.suspended_at.is_some() {
            "suspended"
        } else {
            "connected"
        };
        table.row([
            if inst.is_active { "*" } else { "" }.to_string(),
            inst.account_login.clone(),
            inst.account_type.clone(),
            inst.installation_id.to_string(),
            format!(
                "{} selected / {}",
                inst.selected_repo_count, inst.repo_count
            ),
            state.to_string(),
        ]);
    }
    table.print();
}

pub fn visibility_label(repo: &GitHubRepository) -> String {
    match (repo.private, repo.archived) {
        (true, true) => "private · archived".into(),
        (true, false) => "private".into(),
        (false, true) => "public · archived".into(),
        (false, false) => "public".into(),
    }
}

/// Open a URL in the user's browser; disabled when `SPINE_NO_BROWSER=1`.
pub fn open_browser(url: &str) -> bool {
    if std::env::var("SPINE_NO_BROWSER")
        .map(|v| matches!(v.trim(), "1" | "true" | "yes"))
        .unwrap_or(false)
    {
        return false;
    }
    let mut command = if cfg!(target_os = "macos") {
        Command::new("open")
    } else if cfg!(windows) {
        let mut command = Command::new("cmd");
        command.args(["/C", "start", ""]);
        command
    } else {
        Command::new("xdg-open")
    };
    command
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn hyperlink(url: &str) -> String {
    if std::io::stdout().is_terminal() {
        format!("\x1b]8;;{url}\x1b\\{url}\x1b]8;;\x1b\\")
    } else {
        url.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_repos() -> Vec<GitHubRepository> {
        vec![
            GitHubRepository {
                repo_id: 1,
                installation_id: 1001,
                full_name: "warpdotdev/docs".into(),
                name: "docs".into(),
                owner_login: "warpdotdev".into(),
                default_branch: "main".into(),
                private: false,
                archived: false,
                html_url: "https://github.com/warpdotdev/docs".into(),
                is_selected: true,
                synced_at: "2026-12-17T10:00:00Z".into(),
            },
            GitHubRepository {
                repo_id: 2,
                installation_id: 1001,
                full_name: "warpdotdev/docs-internal".into(),
                name: "docs-internal".into(),
                owner_login: "warpdotdev".into(),
                default_branch: "main".into(),
                private: true,
                archived: false,
                html_url: "https://github.com/warpdotdev/docs-internal".into(),
                is_selected: false,
                synced_at: "2026-12-17T10:00:00Z".into(),
            },
        ]
    }

    #[test]
    fn repo_names_accept_full_and_short_forms_and_compute_modes() {
        let repos = sample_repos();
        let resolved =
            resolve_repo_names(&repos, &["WARPDOTDEV/docs".into(), "docs-internal".into()])
                .unwrap();
        assert_eq!(
            resolved,
            vec!["warpdotdev/docs", "warpdotdev/docs-internal"]
        );
        assert_eq!(
            compute_selection(&repos, &["warpdotdev/docs-internal".into()], true, false),
            vec!["warpdotdev/docs", "warpdotdev/docs-internal"]
        );
        assert_eq!(
            compute_selection(&repos, &["warpdotdev/docs".into()], false, true),
            Vec::<String>::new()
        );
        assert!(resolve_repo_names(&repos, &["missing".into()]).is_err());
    }
}
