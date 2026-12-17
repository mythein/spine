//! Work done off the drawing thread: reading who is signed in, running a `spine` command
//! and following a run. Each sends what it finds back as a `Msg`.

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::Value;

use crate::commands::auth::{store_key, SignedIn};
use crate::commands::github::{self as gh_api, GitHubStatus, ReposList, SelectionResult};
use crate::config::Settings;
use crate::http::ApiClient;
use crate::output::{cell, format_micros};

/// Who is signed in and what the account can do, for the bars around the screen.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Profile {
    pub email: String,
    pub organization: String,
    /// `$12.50`, when the balance could be read.
    pub balance: Option<String>,
    /// Whether runs may be started; `None` when it could not be asked.
    pub training_open: Option<bool>,
    /// What the account holds, for the welcome card; each `None` when it could not be read.
    pub tasks: Option<usize>,
    pub runs_under_way: Option<usize>,
    pub models_served: Option<usize>,
    /// Active GitHub org login & selected repo count, when connected.
    pub github_org: Option<String>,
    pub github_selected_repos: usize,
}

#[derive(Debug)]
pub enum GithubMsg {
    Loaded {
        result: Result<(GitHubStatus, Option<ReposList>), String>,
        notice: Option<String>,
    },
    ConnectStarted {
        job: u64,
        install_url: String,
        opened: bool,
    },
    ConnectFinished {
        job: u64,
        result: Result<(GitHubStatus, Option<ReposList>, String), String>,
    },
    SelectionSaved(Result<SelectionResult, String>),
}

#[derive(Debug)]
pub enum Msg {
    Profile(Result<Profile, String>),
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
    /// Following a run stopped: it ended, it was stopped, or it could not be read.
    Followed {
        job: u64,
        error: Option<String>,
    },
    /// A cancellation request triggered from the watch dashboard finished.
    Cancelled {
        job: u64,
        result: Result<Value, String>,
    },
    /// Background update for the interactive `/github` screen.
    Github(Box<GithubMsg>),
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

pub fn profile(settings: Settings, key: String, tx: Sender<Msg>) {
    thread::spawn(move || {
        let client = match ApiClient::new(&settings.base_url, &key) {
            Ok(client) => client,
            Err(error) => {
                let _ = tx.send(Msg::Profile(Err(error.message)));
                return;
            }
        };
        let who = match client.get_json(&["v1", "auth", "whoami"], &[]) {
            Ok(who) => who,
            Err(error) => {
                let _ = tx.send(Msg::Profile(Err(error.summary())));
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
        let runs = count(&["v1", "runs"], "runs", &|run| {
            matches!(
                run.get("status").and_then(Value::as_str),
                Some("queued" | "running")
            )
        });
        let training_open = runs
            .as_ref()
            .and_then(|(json, _)| json.get("training_open").and_then(Value::as_bool));
        let tasks = count(&["v1", "tasks"], "tasks", &|_| true).map(|(_, n)| n);
        let models = count(&["v1", "models"], "models", &|model| {
            model.pointer("/serving/status").and_then(Value::as_str) == Some("on")
        });
        let (github_org, github_selected_repos) = gh_api::fetch_status_raw(&client)
            .ok()
            .and_then(|(_, st)| {
                st.active_installation()
                    .map(|inst| (inst.account_login.clone(), st.selected_repo_count))
            })
            .map_or((None, 0), |(org, count)| (Some(org), count));
        let _ = tx.send(Msg::Profile(Ok(Profile {
            email: cell(who.get("email"), ""),
            organization: cell(who.get("org_name"), ""),
            balance,
            training_open,
            tasks,
            runs_under_way: runs.map(|(_, n)| n),
            models_served: models.map(|(_, n)| n),
            github_org,
            github_selected_repos,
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

pub fn sign_in(settings: Settings, key: String, tx: Sender<Msg>) {
    thread::spawn(move || {
        let result = store_key(&settings, &key).map_err(|error| match error.details {
            Some(details) => format!("{}: {details}", error.message),
            None => error.message,
        });
        let _ = tx.send(Msg::SignedIn(result));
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

/// Ask for a run every `interval` and send it, until it ends or `Handle::stop`.
pub fn follow(
    settings: Settings,
    key: String,
    run_id: String,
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
                    error: Some(error.message),
                });
                return;
            }
        };
        let interval = settings.poll_interval.max(Duration::from_millis(500));
        loop {
            if me.stopped() {
                let _ = tx.send(Msg::Followed { job, error: None });
                return;
            }
            match client.get_json(&["v1", "runs", &run_id], &[]) {
                Ok(run) => {
                    let ended = crate::commands::run::finished(&run);
                    let _ = tx.send(Msg::Run { job, run });
                    if ended {
                        let _ = tx.send(Msg::Followed { job, error: None });
                        return;
                    }
                }
                Err(error) => {
                    let _ = tx.send(Msg::Followed {
                        job,
                        error: Some(error.summary()),
                    });
                    return;
                }
            }
            // Sleep in short steps so a stop is felt at once.
            let mut slept = Duration::ZERO;
            while slept < interval && !me.stopped() {
                thread::sleep(Duration::from_millis(50));
                slept += Duration::from_millis(50);
            }
        }
    });
    handle
}

/// Ask the server to cancel a run without blocking the drawing thread.
pub fn cancel_run(settings: Settings, key: String, run_id: String, job: u64, tx: Sender<Msg>) {
    thread::spawn(move || {
        let result = ApiClient::new(&settings.base_url, &key)
            .map_err(|error| error.message)
            .and_then(|client| {
                client
                    .send_json("POST", &["v1", "runs", &run_id, "cancel"], None)
                    .map_err(|error| error.summary())
            });
        let _ = tx.send(Msg::Cancelled { job, result });
    });
}

fn load_github_pair(
    client: &ApiClient,
    installation_id: Option<u64>,
) -> Result<(GitHubStatus, Option<ReposList>), String> {
    let (_, status) = gh_api::fetch_status_raw(client).map_err(|e| e.to_string())?;
    let target = installation_id.or(status.active_installation_id);
    let repos = if let Some(inst_id) = target {
        Some(
            gh_api::fetch_repos_raw(client, Some(inst_id), None, false)
                .map_err(|e| e.to_string())?
                .1,
        )
    } else {
        None
    };
    Ok((status, repos))
}

pub fn github_load(settings: Settings, key: String, tx: Sender<Msg>) {
    thread::spawn(move || {
        let result = ApiClient::new(&settings.base_url, &key)
            .map_err(|e| e.to_string())
            .and_then(|client| load_github_pair(&client, None));
        let _ = tx.send(Msg::Github(Box::new(GithubMsg::Loaded {
            result,
            notice: None,
        })));
    });
}

pub fn github_switch_org(settings: Settings, key: String, installation_id: u64, tx: Sender<Msg>) {
    thread::spawn(move || {
        let outcome = ApiClient::new(&settings.base_url, &key)
            .map_err(|e| e.to_string())
            .and_then(|client| {
                let (_, activated) =
                    gh_api::activate_org(&client, installation_id).map_err(|e| e.to_string())?;
                let pair = load_github_pair(&client, Some(installation_id))?;
                Ok((
                    pair,
                    format!(
                        "Active GitHub organization switched to {}.",
                        activated.installation.account_login
                    ),
                ))
            });
        let (result, notice) = match outcome {
            Ok((pair, msg)) => (Ok(pair), Some(msg)),
            Err(err) => (Err(err), None),
        };
        let _ = tx.send(Msg::Github(Box::new(GithubMsg::Loaded { result, notice })));
    });
}

pub fn github_sync(settings: Settings, key: String, installation_id: Option<u64>, tx: Sender<Msg>) {
    thread::spawn(move || {
        let outcome = ApiClient::new(&settings.base_url, &key)
            .map_err(|e| e.to_string())
            .and_then(|client| {
                let (_, synced) =
                    gh_api::sync_repos_raw(&client, installation_id).map_err(|e| e.to_string())?;
                let (_, status) = gh_api::fetch_status_raw(&client).map_err(|e| e.to_string())?;
                let msg = format!(
                    "Synced {} accessible repo(s) from GitHub for {}.",
                    synced.total_count, synced.installation.account_login
                );
                Ok(((status, Some(synced)), msg))
            });
        let (result, notice) = match outcome {
            Ok((pair, msg)) => (Ok(pair), Some(msg)),
            Err(err) => (Err(err), None),
        };
        let _ = tx.send(Msg::Github(Box::new(GithubMsg::Loaded { result, notice })));
    });
}

pub fn github_save_selection(
    settings: Settings,
    key: String,
    installation_id: u64,
    repo_ids: Vec<u64>,
    tx: Sender<Msg>,
) {
    thread::spawn(move || {
        let result = ApiClient::new(&settings.base_url, &key)
            .map_err(|e| e.to_string())
            .and_then(|client| {
                gh_api::update_selection_by_ids(&client, Some(installation_id), &repo_ids)
                    .map(|(_, saved)| saved)
                    .map_err(|e| e.to_string())
            });
        let _ = tx.send(Msg::Github(Box::new(GithubMsg::SelectionSaved(result))));
    });
}

pub fn github_disconnect(settings: Settings, key: String, installation_id: u64, tx: Sender<Msg>) {
    thread::spawn(move || {
        let outcome = ApiClient::new(&settings.base_url, &key)
            .map_err(|e| e.to_string())
            .and_then(|client| {
                gh_api::disconnect_org(&client, installation_id).map_err(|e| e.to_string())?;
                let pair = load_github_pair(&client, None)?;
                Ok((pair, "Disconnected GitHub organization.".to_string()))
            });
        let (result, notice) = match outcome {
            Ok((pair, msg)) => (Ok(pair), Some(msg)),
            Err(err) => (Err(err), None),
        };
        let _ = tx.send(Msg::Github(Box::new(GithubMsg::Loaded { result, notice })));
    });
}

/// Start a GitHub App OAuth install flow and poll `GET /v1/github/connect/{state}` in the
/// background without blocking the TUI drawing loop.
pub fn github_connect(settings: Settings, key: String, job: u64, tx: Sender<Msg>) -> Handle {
    let handle = Handle::default();
    let me = handle.clone();
    thread::spawn(move || {
        let client = match ApiClient::new(&settings.base_url, &key) {
            Ok(client) => client,
            Err(error) => {
                let _ = tx.send(Msg::Github(Box::new(GithubMsg::ConnectFinished {
                    job,
                    result: Err(error.to_string()),
                })));
                return;
            }
        };
        let started = match gh_api::start_connect_flow(&client, "tui") {
            Ok(started) => started,
            Err(error) => {
                let _ = tx.send(Msg::Github(Box::new(GithubMsg::ConnectFinished {
                    job,
                    result: Err(error.to_string()),
                })));
                return;
            }
        };
        let opened = !settings.no_browser && open(&started.install_url);
        let _ = tx.send(Msg::Github(Box::new(GithubMsg::ConnectStarted {
            job,
            install_url: started.install_url.clone(),
            opened,
        })));
        let interval = settings.poll_interval.max(Duration::from_millis(50));
        let deadline = std::time::Instant::now() + Duration::from_secs(300);
        loop {
            if me.stopped() {
                return;
            }
            match gh_api::poll_connect_flow(&client, &started.state) {
                Ok((_, poll)) => match poll.status.as_str() {
                    "pending" => {}
                    "completed" => {
                        let loaded = load_github_pair(&client, None).map(|(st, repos)| {
                            let msg = match poll.installation {
                                Some(inst) => format!(
                                    "Connected {} ({} accessible repo(s)).",
                                    inst.account_login, inst.repo_count
                                ),
                                None => "Connected GitHub.".into(),
                            };
                            (st, repos, msg)
                        });
                        let _ = tx.send(Msg::Github(Box::new(GithubMsg::ConnectFinished {
                            job,
                            result: loaded,
                        })));
                        return;
                    }
                    "failed" | "expired" => {
                        let msg = poll
                            .error
                            .unwrap_or_else(|| format!("GitHub connection {}.", poll.status));
                        let _ = tx.send(Msg::Github(Box::new(GithubMsg::ConnectFinished {
                            job,
                            result: Err(msg),
                        })));
                        return;
                    }
                    other => {
                        let _ = tx.send(Msg::Github(Box::new(GithubMsg::ConnectFinished {
                            job,
                            result: Err(format!("Unexpected connection status: {other}")),
                        })));
                        return;
                    }
                },
                Err(error) => {
                    let _ = tx.send(Msg::Github(Box::new(GithubMsg::ConnectFinished {
                        job,
                        result: Err(error.to_string()),
                    })));
                    return;
                }
            }
            if std::time::Instant::now() >= deadline {
                let _ = tx.send(Msg::Github(Box::new(GithubMsg::ConnectFinished {
                    job,
                    result: Err("Timed out waiting for GitHub authorization.".into()),
                })));
                return;
            }
            let mut slept = Duration::ZERO;
            while slept < interval && !me.stopped() {
                thread::sleep(Duration::from_millis(25));
                slept += Duration::from_millis(25);
            }
        }
    });
    handle
}

/// Open a page in the browser; `false` when no browser could be started.
pub fn open(url: &str) -> bool {
    gh_api::open_browser(url)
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
}
