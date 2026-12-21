//! Work done off the drawing thread: reading who is signed in, loading the
//! Projects -> Experiences workspace, running a `spine` command, and following
//! an experience or run. Each sends what it finds back as a `Msg`.

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

use crate::commands::auth::{store_key_checked, SignedIn, StoreKeyError};
use crate::commands::usage::TokenUsageReport;
use crate::config::{Settings, ENV_NO_AUTO_UPDATE};
use crate::http::{ApiClient, ApiError};
use crate::output::{cell, format_micros};
use crate::update::{self, UpdateBanner, UpdateOutcome};

/// Who is signed in and what the account holds, for the bars around the screen.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Profile {
    pub email: String,
    pub organization: String,
    pub org_kind: Option<String>,
    pub org_role: Option<String>,
    /// `$12.50`, when the balance could be read.
    pub balance: Option<String>,
    pub projects: Option<usize>,
    pub experiences: Option<usize>,
    pub experiences_live: Option<usize>,
    pub experiences_learning: Option<usize>,
    pub experiences_needs_input: Option<usize>,
}

pub type WorkspaceSnapshot = (Vec<Value>, Vec<Value>, Option<TokenUsageReport>);

#[derive(Debug)]
pub enum WorkspaceMsg {
    Loaded(Result<WorkspaceSnapshot, String>),
    ExperienceLoaded {
        experience_id: String,
        result: Result<(Value, Vec<Value>), String>,
    },
    UpdateSent {
        experience_id: String,
        result: Result<Value, String>,
    },
    StateChanged {
        experience_id: String,
        result: Result<Value, String>,
    },
    DecideResult {
        experience_id: String,
        result: Result<Value, String>,
    },
}

#[derive(Debug)]
pub enum UsageMsg {
    Loaded(TokenUsageReport),
    Unsupported,
    Error(String),
}

#[derive(Debug)]
pub enum Msg {
    Profile(Result<Profile, String>),
    /// The server no longer accepts this key.
    KeyRejected(String),
    SignedIn(Result<SignedIn, String>),
    /// A line a command wrote: to standard output, or to standard error.
    Line {
        job: u64,
        text: String,
        error: bool,
    },
    /// A command ended with this exit code.
    Exited {
        job: u64,
        code: i32,
    },
    /// The latest state of a followed run.
    Run {
        job: u64,
        run: Value,
    },
    /// The latest state of a followed experience.
    ExperienceWatch {
        job: u64,
        status: Value,
        updates: Vec<Value>,
    },
    /// Following an experience or run stopped: it settled, was stopped, or could not be read.
    Followed {
        job: u64,
        error: Option<String>,
    },
    /// A cancel or pause request triggered from the watch view finished.
    Cancelled {
        job: u64,
        result: Result<Value, String>,
    },
    /// Background update for the Projects -> Experiences workspace.
    Workspace(Box<WorkspaceMsg>),
    /// Background update for the `/usage` screen.
    Usage(Box<UsageMsg>),
    /// Result of a quiet startup background update check/install.
    UpdateBanner(Option<UpdateBanner>),
    /// Result of an explicit `/update` invocation.
    UpdateFinished {
        job: u64,
        result: Result<UpdateOutcome, String>,
    },
}

/// A command started from the screen, so Ctrl-C can stop it.
#[derive(Clone, Default)]
pub struct Handle {
    child: Arc<Mutex<Option<Child>>>,
    stop: Arc<AtomicBool>,
}

impl Handle {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut child) = self.child.lock() {
            if let Some(child) = child.as_mut() {
                let _ = child.kill();
            }
        }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}

fn safe_client_error(error: crate::error::CliError) -> String {
    let lower = error.message.to_ascii_lowercase();
    if lower.contains("http://")
        || lower.contains("https://")
        || lower.contains("url")
        || lower.contains("127.0.0.")
        || lower.contains("localhost")
    {
        "Could not connect to Mythein. Please check your configuration and try again.".into()
    } else if error.message.trim().is_empty() {
        "Could not connect to Mythein. Please try again.".into()
    } else {
        error.message
    }
}

pub fn profile(settings: Settings, key: String, tx: Sender<Msg>) {
    thread::spawn(move || {
        let client = match ApiClient::new(&settings.base_url, &key) {
            Ok(client) => client,
            Err(error) => {
                let _ = tx.send(Msg::Profile(Err(safe_client_error(error))));
                return;
            }
        };
        let who = match client.get_json(&["v1", "auth", "whoami"], &[]) {
            Ok(who) => who,
            Err(ApiError::Status { status: 401, .. }) => {
                let _ = tx.send(Msg::KeyRejected(key));
                return;
            }
            Err(error) => {
                let _ = tx.send(Msg::Profile(Err(error.tui_summary())));
                return;
            }
        };
        let balance = client
            .get_json(&["v1", "billing", "balance"], &[])
            .ok()
            .and_then(|money| balance(&money));
        let count = |path: &[&str], key: &str, keep: &dyn Fn(&Value) -> bool| {
            client.get_json(path, &[]).ok().map(|json| {
                let listed = json
                    .get(key)
                    .and_then(Value::as_array)
                    .map_or(0, |all| all.iter().filter(|v| keep(v)).count());
                (json, listed)
            })
        };
        let projects = count(&["v1", "projects"], "projects", &|_| true).map(|(_, n)| n);
        let experiences_resp = count(&["v1", "experiences"], "experiences", &|_| true);
        let experiences = experiences_resp.as_ref().map(|(_, n)| *n);
        let exp_items = experiences_resp
            .as_ref()
            .and_then(|(json, _)| json.get("experiences").and_then(Value::as_array));
        let experiences_live = exp_items.map(|all| {
            all.iter()
                .filter(|e| {
                    e.get("served")
                        .and_then(Value::as_bool)
                        .or_else(|| e.pointer("/serving/live").and_then(Value::as_bool))
                        .unwrap_or(false)
                })
                .count()
        });
        let experiences_learning = exp_items.map(|all| {
            all.iter()
                .filter(|e| {
                    matches!(
                        e.get("stage").and_then(Value::as_str),
                        Some("setting_up" | "training" | "updating")
                    )
                })
                .count()
        });
        let experiences_needs_input = exp_items.map(|all| {
            all.iter()
                .filter(|e| {
                    e.get("needs_input").and_then(Value::as_bool) == Some(true)
                        || e.get("stage").and_then(Value::as_str) == Some("needs_input")
                })
                .count()
        });
        let _ = tx.send(Msg::Profile(Ok(Profile {
            email: cell(who.get("email"), ""),
            organization: cell(who.get("org_name"), ""),
            org_kind: who
                .get("org_kind")
                .and_then(Value::as_str)
                .map(str::to_string),
            org_role: who
                .get("org_role")
                .and_then(Value::as_str)
                .map(str::to_string),
            balance,
            projects,
            experiences,
            experiences_live,
            experiences_learning,
            experiences_needs_input,
        })));
    });
}

/// `$12.50` from the balance answer, in dollars to the cent.
fn balance(money: &Value) -> Option<String> {
    let micros = money.get("balance_micros").and_then(Value::as_i64)?;
    let text = format_micros(i128::from(micros));
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, "00"));
    let cents: String = fraction
        .chars()
        .chain(std::iter::repeat('0'))
        .take(2)
        .collect();
    Some(match whole.strip_prefix('-') {
        Some(whole) => format!("-${whole}.{cents}"),
        None => format!("${whole}.{cents}"),
    })
}

/// Check and store a pasted key, in place of `rejected`, the one no longer accepted.
pub fn sign_in(settings: Settings, key: String, rejected: Option<String>, tx: Sender<Msg>) {
    thread::spawn(move || {
        let result =
            store_key_checked(&settings, &key, rejected.as_deref()).map_err(|error| match error {
                StoreKeyError::Api(ApiError::Status {
                    status: 401 | 403, ..
                }) => "That API key was rejected. Check it and try again.".into(),
                StoreKeyError::Api(api_err) => api_err.tui_summary(),
                StoreKeyError::Validation(cli_err) | StoreKeyError::Other(cli_err) => {
                    safe_client_error(cli_err)
                }
            });
        if result.is_ok() {
            crate::consent::sync_backend_with_key(&settings, key.trim(), "tui");
        }
        let _ = tx.send(Msg::SignedIn(result));
    });
}

/// Best-effort background sync of legal acceptance after accepting in the TUI.
pub fn sync_legal_consent(settings: Settings, key: String, surface: &'static str) {
    thread::spawn(move || {
        crate::consent::sync_backend_with_key(&settings, &key, surface);
    });
}

/// Run this same program with `args`, its tables fitted to `width`, and send each line it
/// writes. Nothing can be typed to it: a question it asks reads an empty answer.
pub fn spine(args: Vec<String>, width: u16, job: u64, tx: Sender<Msg>) -> Handle {
    let handle = Handle::default();
    let program = std::env::current_exe();
    let spawned = program.map_err(|e| e.to_string()).and_then(|program| {
        Command::new(program)
            .args(&args)
            .env("SPINE_TABLE_WIDTH", width.to_string())
            .env("NO_COLOR", "1")
            .env("SPINE_TUI_ERRORS", "1")
            .env(ENV_NO_AUTO_UPDATE, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())
    });
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => {
            let _ = tx.send(Msg::Line {
                job,
                text: format!("Could not start spine: {error}"),
                error: true,
            });
            let _ = tx.send(Msg::Exited { job, code: 1 });
            return handle;
        }
    };
    let readers = [
        child
            .stdout
            .take()
            .map(|out| (Box::new(out) as Box<dyn Read + Send>, false)),
        child
            .stderr
            .take()
            .map(|err| (Box::new(err) as Box<dyn Read + Send>, true)),
    ];
    *handle.child.lock().expect("a fresh lock") = Some(child);
    let pipes: Vec<_> = readers
        .into_iter()
        .flatten()
        .map(|(pipe, error)| {
            let tx = tx.clone();
            thread::spawn(move || {
                for line in BufReader::new(pipe).lines() {
                    let Ok(line) = line else { break };
                    // A line drawn over itself (`\r`) shows as its last state.
                    let text = line.rsplit('\r').next().unwrap_or("").to_string();
                    let _ = tx.send(Msg::Line { job, text, error });
                }
            })
        })
        .collect();
    let waiter = handle.clone();
    thread::spawn(move || {
        for pipe in pipes {
            let _ = pipe.join();
        }
        let code = loop {
            let mut slot = waiter.child.lock().expect("the lock is not poisoned");
            let Some(child) = slot.as_mut() else { break 1 };
            match child.try_wait() {
                Ok(Some(status)) => break status.code().unwrap_or(130),
                Ok(None) => {
                    drop(slot);
                    thread::sleep(Duration::from_millis(20));
                }
                Err(_) => break 1,
            }
        };
        let code = if waiter.stopped() { 130 } else { code };
        let _ = tx.send(Msg::Exited { job, code });
    });
    handle
}

fn experience_settled(status: &Value) -> bool {
    match status.get("stage").and_then(Value::as_str) {
        Some("ready") => {
            let auto_serve = status
                .get("auto_serve")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let serving_status = cell(status.pointer("/serving/status"), "off");
            !(auto_serve && serving_status == "starting")
        }
        Some("needs_input" | "paused" | "archived" | "error") => true,
        _ => false,
    }
}

fn sleep_interruptible(interval: Duration, handle: &Handle) {
    let mut slept = Duration::ZERO;
    while slept < interval && !handle.stopped() {
        thread::sleep(Duration::from_millis(50));
        slept += Duration::from_millis(50);
    }
}

/// Poll an experience first (falling back to a legacy run on 404) until it settles or stops.
pub fn follow(
    settings: Settings,
    key: String,
    target_id: String,
    job: u64,
    tx: Sender<Msg>,
) -> Handle {
    let handle = Handle::default();
    let me = handle.clone();
    thread::spawn(move || {
        let client = match ApiClient::new(&settings.base_url, &key) {
            Ok(client) => client,
            Err(error) => {
                let _ = tx.send(Msg::Followed {
                    job,
                    error: Some(safe_client_error(error)),
                });
                return;
            }
        };
        let interval = settings.poll_interval.max(Duration::from_millis(500));
        let mut use_run = false;
        loop {
            if me.stopped() {
                let _ = tx.send(Msg::Followed { job, error: None });
                return;
            }
            if !use_run {
                match client.get_json(&["v1", "experiences", &target_id, "status"], &[]) {
                    Ok(status) => {
                        let updates = client
                            .get_json(
                                &["v1", "experiences", &target_id, "updates"],
                                &[("limit", "15")],
                            )
                            .ok()
                            .and_then(|v| v.get("updates").and_then(Value::as_array).cloned())
                            .unwrap_or_default();
                        let ended = experience_settled(&status);
                        let _ = tx.send(Msg::ExperienceWatch {
                            job,
                            status,
                            updates,
                        });
                        if ended {
                            let _ = tx.send(Msg::Followed { job, error: None });
                            return;
                        }
                        sleep_interruptible(interval, &me);
                        continue;
                    }
                    Err(crate::http::ApiError::Status { status: 404, .. }) => {
                        use_run = true;
                    }
                    Err(error) => {
                        let _ = tx.send(Msg::Followed {
                            job,
                            error: Some(error.tui_summary()),
                        });
                        return;
                    }
                }
            }
            match client.get_json(&["v1", "runs", &target_id], &[]) {
                Ok(run) => {
                    let ended = crate::commands::format::finished(&run);
                    let _ = tx.send(Msg::Run { job, run });
                    if ended {
                        let _ = tx.send(Msg::Followed { job, error: None });
                        return;
                    }
                }
                Err(error) => {
                    let _ = tx.send(Msg::Followed {
                        job,
                        error: Some(error.tui_summary()),
                    });
                    return;
                }
            }
            sleep_interruptible(interval, &me);
        }
    });
    handle
}

/// Ask the server to cancel a run without blocking the drawing thread.
pub fn cancel_run(settings: Settings, key: String, run_id: String, job: u64, tx: Sender<Msg>) {
    thread::spawn(move || {
        let result = ApiClient::new(&settings.base_url, &key)
            .map_err(safe_client_error)
            .and_then(|client| {
                client
                    .send_json("POST", &["v1", "runs", &run_id, "cancel"], None)
                    .map_err(|error| error.tui_summary())
            });
        let _ = tx.send(Msg::Cancelled { job, result });
    });
}

/// Ask the server to pause a followed experience without blocking the drawing thread.
pub fn pause_experience(
    settings: Settings,
    key: String,
    experience_id: String,
    job: u64,
    tx: Sender<Msg>,
) {
    thread::spawn(move || {
        let result = ApiClient::new(&settings.base_url, &key)
            .map_err(safe_client_error)
            .and_then(|client| {
                client
                    .send_json(
                        "POST",
                        &["v1", "experiences", &experience_id, "state"],
                        Some(&json!({"action": "pause"})),
                    )
                    .map_err(|error| error.tui_summary())
            });
        let _ = tx.send(Msg::Cancelled { job, result });
    });
}

pub fn workspace_load(settings: Settings, key: String, tx: Sender<Msg>) {
    thread::spawn(move || {
        let result = ApiClient::new(&settings.base_url, &key)
            .map_err(safe_client_error)
            .and_then(|client| {
                let projects = client
                    .get_json(&["v1", "projects"], &[])
                    .map_err(|e| e.tui_summary())?
                    .get("projects")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let experiences = client
                    .get_json(&["v1", "experiences"], &[])
                    .map_err(|e| e.tui_summary())?
                    .get("experiences")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                // Non-fatal optional token usage fetch: 404/501 or transient errors degrade calmly.
                let usage = client
                    .get_json(&["v1", "usage", "tokens"], &[("days", "14")])
                    .ok()
                    .map(|raw| TokenUsageReport::from_value(&raw));
                Ok((projects, experiences, usage))
            });
        let _ = tx.send(Msg::Workspace(Box::new(WorkspaceMsg::Loaded(result))));
    });
}

pub fn load_usage(settings: Settings, key: String, days: u16, tx: Sender<Msg>) {
    thread::spawn(move || {
        let days_str = days.clamp(1, 90).to_string();
        let msg = match ApiClient::new(&settings.base_url, &key) {
            Err(error) => UsageMsg::Error(safe_client_error(error)),
            Ok(client) => match client.get_json(&["v1", "usage", "tokens"], &[("days", &days_str)])
            {
                Ok(raw) => UsageMsg::Loaded(TokenUsageReport::from_value(&raw)),
                Err(ApiError::Status {
                    status: 404 | 501, ..
                }) => UsageMsg::Unsupported,
                Err(error) => UsageMsg::Error(error.tui_summary()),
            },
        };
        let _ = tx.send(Msg::Usage(Box::new(msg)));
    });
}

pub fn workspace_load_experience(
    settings: Settings,
    key: String,
    experience_id: String,
    tx: Sender<Msg>,
) {
    thread::spawn(move || {
        let result = ApiClient::new(&settings.base_url, &key)
            .map_err(safe_client_error)
            .and_then(|client| {
                let status = client
                    .get_json(&["v1", "experiences", &experience_id, "status"], &[])
                    .map_err(|e| e.tui_summary())?;
                let updates = client
                    .get_json(
                        &["v1", "experiences", &experience_id, "updates"],
                        &[("limit", "15")],
                    )
                    .ok()
                    .and_then(|v| v.get("updates").and_then(Value::as_array).cloned())
                    .unwrap_or_default();
                Ok((status, updates))
            });
        let _ = tx.send(Msg::Workspace(Box::new(WorkspaceMsg::ExperienceLoaded {
            experience_id,
            result,
        })));
    });
}

pub fn workspace_send_update(
    settings: Settings,
    key: String,
    experience_id: String,
    message: String,
    kind: String,
    tx: Sender<Msg>,
) {
    thread::spawn(move || {
        let result = ApiClient::new(&settings.base_url, &key)
            .map_err(safe_client_error)
            .and_then(|client| {
                client
                    .send_json(
                        "POST",
                        &["v1", "experiences", &experience_id, "updates"],
                        Some(&json!({"message": message, "kind": kind})),
                    )
                    .map_err(|e| e.tui_summary())
            });
        let _ = tx.send(Msg::Workspace(Box::new(WorkspaceMsg::UpdateSent {
            experience_id,
            result,
        })));
    });
}

pub fn workspace_set_state(
    settings: Settings,
    key: String,
    experience_id: String,
    action: String,
    tx: Sender<Msg>,
) {
    thread::spawn(move || {
        let result = ApiClient::new(&settings.base_url, &key)
            .map_err(safe_client_error)
            .and_then(|client| {
                client
                    .send_json(
                        "POST",
                        &["v1", "experiences", &experience_id, "state"],
                        Some(&json!({"action": action})),
                    )
                    .map_err(|e| e.tui_summary())
            });
        let _ = tx.send(Msg::Workspace(Box::new(WorkspaceMsg::StateChanged {
            experience_id,
            result,
        })));
    });
}

pub fn workspace_decide(
    settings: Settings,
    key: String,
    experience_id: String,
    state: Value,
    tx: Sender<Msg>,
) {
    thread::spawn(move || {
        let result = ApiClient::new(&settings.base_url, &key)
            .map_err(safe_client_error)
            .and_then(|client| {
                client
                    .send_json(
                        "POST",
                        &["v1", "experiences", &experience_id, "decide"],
                        Some(&json!({"state": state})),
                    )
                    .map_err(|e| e.tui_summary())
            });
        let _ = tx.send(Msg::Workspace(Box::new(WorkspaceMsg::DecideResult {
            experience_id,
            result,
        })));
    });
}

/// Open a page in the browser; `false` when disabled or no browser could be started.
pub fn open(url: &str) -> bool {
    if std::env::var("SPINE_NO_BROWSER")
        .map(|v| !v.is_empty() && v != "0")
        .unwrap_or(false)
    {
        return false;
    }
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(url);
        c
    };
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", "", url]);
        c
    };
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

/// Quietly check for (and install, if writable) a newer Spine release in the background.
pub fn auto_update(settings: Settings, tx: Sender<Msg>) {
    thread::spawn(move || {
        let banner = update::run_background_update(&settings);
        let _ = tx.send(Msg::UpdateBanner(banner));
    });
}

/// Run an explicit `/update` or `/update --check` off the drawing thread.
pub fn run_update(settings: Settings, check_only: bool, job: u64, tx: Sender<Msg>) -> Handle {
    let handle = Handle::default();
    let waiter = handle.clone();
    thread::spawn(move || {
        let result = update::run_interactive_update(&settings, check_only).map_err(|e| e.summary());
        if !waiter.stopped() {
            let _ = tx.send(Msg::UpdateFinished { job, result });
        }
    });
    handle
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_balance_is_shown_to_the_cent() {
        assert_eq!(
            balance(&json!({"balance_micros": 12_500_000})).as_deref(),
            Some("$12.50")
        );
        assert_eq!(
            balance(&json!({"balance_micros": 0})).as_deref(),
            Some("$0.00")
        );
        assert_eq!(
            balance(&json!({"balance_micros": 1_234_567})).as_deref(),
            Some("$1.23")
        );
        assert_eq!(
            balance(&json!({"balance_micros": -500_000})).as_deref(),
            Some("-$0.50")
        );
        assert_eq!(balance(&json!({})), None);
    }

    #[test]
    fn experience_settled_waits_while_auto_serve_is_starting() {
        assert!(!experience_settled(&json!({
            "stage": "ready",
            "auto_serve": true,
            "serving": {"status": "starting"}
        })));
        assert!(!experience_settled(&json!({
            "stage": "ready",
            "serving": {"status": "starting"}
        })));
        assert!(experience_settled(&json!({
            "stage": "ready",
            "auto_serve": false,
            "serving": {"status": "starting"}
        })));
        assert!(experience_settled(&json!({
            "stage": "ready",
            "auto_serve": true,
            "serving": {"status": "live"}
        })));
        assert!(experience_settled(&json!({"stage": "needs_input"})));
        assert!(!experience_settled(&json!({"stage": "training"})));
    }
}
