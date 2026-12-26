//! An in-memory stand-in for the Spine API, for tests and local trials.
//!
//! It serves the account and billing routes of the fixed server contract and
//! the checkpoint, session and storage routes proposed in `docs/api.md`.
//! Everything it returns is made up. It is used by the integration tests and
//! by `cargo run --example mock_server`.

#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use percent_encoding::percent_decode_str;
use serde_json::{json, Value};
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};
use tiny_http::{Header, Method, Request, Response, Server};

/// The one API key the mock accepts. It is not a key of any real service.
pub const VALID_KEY: &str = "mock-key-alpha-0000";
pub const KEY_ID: &str = "5f0c1b1e-0000-4000-8000-0000000000aa";
pub const KEY_NAME: &str = "spine-cli-mock";
pub const USER_ID: &str = "0b000000-0000-4000-8000-00000000000b";
pub const USER_EMAIL: &str = "ada@example.com";
pub const ORG_ID: &str = "0a000000-0000-4000-8000-00000000000a";
pub const ORG_NAME: &str = "Example Lab";
pub const DECISION_ID: &str = "d1500000-0000-4000-8000-0000000000d1";

const MIN_TTL_SECONDS: i64 = 3600;
const MAX_TTL_SECONDS: i64 = 315_360_000;

#[derive(Debug, Clone)]
pub struct Recorded {
    pub method: String,
    /// Path and query as sent.
    pub target: String,
    pub api_key: Option<String>,
    pub body: String,
}

/// What the tests can change about the mock's behaviour.
pub struct State {
    pub requests: Vec<Recorded>,
    pub revoked_keys: HashSet<String>,
    pub checkpoints: Vec<Value>,
    /// How many times a background job answers "pending" before "ready".
    pub pending_answers: u32,
    pending_seen: HashMap<String, u32>,
    /// Checkpoint paths whose deletion fails with a server error.
    pub failing_deletes: HashSet<String>,
    /// Answer the usage query with no rows.
    pub usage_is_empty: bool,
    /// Make download links expire within a minute, so clients renew them.
    pub links_expire_soon: bool,
    /// Add a file whose path escapes the download directory.
    pub unsafe_file_path: Option<String>,
    /// Behave like a server without the engine routes.
    pub engine_available: bool,
    /// Tasks, each with its `files`, as the API returns them.
    pub tasks: Vec<Value>,
    /// What was uploaded to storage, by file id.
    pub task_objects: HashMap<String, Vec<u8>>,
    /// Make storage refuse uploads, as an expired link would.
    pub uploads_fail: bool,
    /// Name the next reserved file this, whatever the client asked for.
    pub unsafe_task_file_name: Option<String>,
    next_task: u32,
    /// Training runs, as the API returns them.
    pub runs: Vec<Value>,
    /// Whether a run may be started.
    pub training_open: bool,
    /// Trained models, as the API returns them.
    pub models: Vec<Value>,
    /// Whether a model may be served.
    pub serving_open: bool,
    /// What a run becomes, one step for each time it is read: (stage, progress, message).
    /// When the steps run out the run finishes with `run_ends`.
    pub run_steps: Vec<(String, u64, String)>,
    /// Optional `metrics` payload per read (aligned with `run_steps`, plus an optional
    /// final element attached when the run completes via `run_ends`).
    pub run_metrics_steps: Vec<Value>,
    /// (status, message, result) of a run whose steps ran out.
    pub run_ends: (String, String, Value),
    /// Who the key belongs to, and the balance; the constants unless a demo names others.
    pub user_email: String,
    pub org_name: String,
    pub balance_micros: i64,
    pub key_name: String,
    /// GitHub App mock state.
    pub github_configured: bool,
    pub github_installations: Vec<Value>,
    pub github_repos: HashMap<u64, Vec<Value>>,
    pub github_connect_states: HashMap<String, (String, u32)>,
    pub github_connect_error: Option<String>,
    pub github_connect_result: Option<(Value, Vec<Value>)>,
    pub github_sync_added_repo: Option<Value>,
    next_github_state: u32,
}

impl State {
    fn new() -> Self {
        Self {
            requests: Vec::new(),
            revoked_keys: HashSet::new(),
            checkpoints: default_checkpoints(),
            pending_answers: 0,
            pending_seen: HashMap::new(),
            failing_deletes: HashSet::new(),
            usage_is_empty: false,
            links_expire_soon: false,
            unsafe_file_path: None,
            engine_available: true,
            tasks: Vec::new(),
            task_objects: HashMap::new(),
            uploads_fail: false,
            unsafe_task_file_name: None,
            next_task: 0,
            runs: Vec::new(),
            models: Vec::new(),
            serving_open: false,
            training_open: true,
            run_steps: Vec::new(),
            run_metrics_steps: Vec::new(),
            run_ends: (
                "succeeded".to_string(),
                "Done. On scenarios it never trained on, the model beats the current method."
                    .to_string(),
                json!({"verdict": "better", "policy_score": -4.25, "baseline_score": -6.0,
                       "difference": 1.75, "margin": 0.3, "scenarios": 64, "gpu_hours": 0.2}),
            ),
            user_email: USER_EMAIL.to_string(),
            org_name: ORG_NAME.to_string(),
            balance_micros: 125_500_000,
            key_name: KEY_NAME.to_string(),
            github_configured: true,
            github_installations: Vec::new(),
            github_repos: HashMap::new(),
            github_connect_states: HashMap::new(),
            github_connect_error: None,
            github_connect_result: None,
            github_sync_added_repo: None,
            next_github_state: 0,
        }
    }

    /// Seed two connected GitHub organizations (`warpdotdev` active, `cerebellar-ai` secondary)
    /// and repositories for CLI & TUI tests.
    pub fn seed_github(&mut self) {
        self.github_installations = vec![
            json!({
                "installation_id": 1001,
                "account_id": 5001,
                "account_login": "warpdotdev",
                "account_type": "Organization",
                "account_avatar_url": "https://avatars.githubusercontent.com/u/5001?v=4",
                "manage_url": "https://github.com/organizations/warpdotdev/settings/installations/1001",
                "repository_selection": "selected",
                "permissions": {"contents": "write", "pull_requests": "write", "metadata": "read"},
                "suspended_at": null,
                "is_active": true,
                "created_at": "2026-12-17T10:00:00Z",
                "updated_at": "2026-12-17T10:05:00Z",
            }),
            json!({
                "installation_id": 2002,
                "account_id": 5002,
                "account_login": "cerebellar-ai",
                "account_type": "Organization",
                "account_avatar_url": "https://avatars.githubusercontent.com/u/5002?v=4",
                "manage_url": "https://github.com/organizations/cerebellar-ai/settings/installations/2002",
                "repository_selection": "all",
                "permissions": {"contents": "write", "issues": "write", "metadata": "read"},
                "suspended_at": null,
                "is_active": false,
                "created_at": "2026-12-17T09:00:00Z",
                "updated_at": "2026-12-17T09:30:00Z",
            }),
        ];
        self.github_repos.insert(
            1001,
            vec![
                json!({
                    "repo_id": 101,
                    "installation_id": 1001,
                    "full_name": "warpdotdev/docs",
                    "name": "docs",
                    "owner_login": "warpdotdev",
                    "default_branch": "main",
                    "private": false,
                    "archived": false,
                    "html_url": "https://github.com/warpdotdev/docs",
                    "is_selected": true,
                    "synced_at": "2026-12-17T10:05:00Z",
                }),
                json!({
                    "repo_id": 102,
                    "installation_id": 1001,
                    "full_name": "warpdotdev/docs-internal",
                    "name": "docs-internal",
                    "owner_login": "warpdotdev",
                    "default_branch": "main",
                    "private": true,
                    "archived": false,
                    "html_url": "https://github.com/warpdotdev/docs-internal",
                    "is_selected": true,
                    "synced_at": "2026-12-17T10:05:00Z",
                }),
                json!({
                    "repo_id": 103,
                    "installation_id": 1001,
                    "full_name": "warpdotdev/legacy-sdk",
                    "name": "legacy-sdk",
                    "owner_login": "warpdotdev",
                    "default_branch": "master",
                    "private": true,
                    "archived": true,
                    "html_url": "https://github.com/warpdotdev/legacy-sdk",
                    "is_selected": false,
                    "synced_at": "2026-12-17T10:05:00Z",
                }),
            ],
        );
        self.github_repos.insert(
            2002,
            vec![
                json!({
                    "repo_id": 201,
                    "installation_id": 2002,
                    "full_name": "cerebellar-ai/spine",
                    "name": "spine",
                    "owner_login": "cerebellar-ai",
                    "default_branch": "main",
                    "private": false,
                    "archived": false,
                    "html_url": "https://github.com/cerebellar-ai/spine",
                    "is_selected": false,
                    "synced_at": "2026-12-17T09:30:00Z",
                }),
                json!({
                    "repo_id": 202,
                    "installation_id": 2002,
                    "full_name": "cerebellar-ai/backend",
                    "name": "backend",
                    "owner_login": "cerebellar-ai",
                    "default_branch": "main",
                    "private": true,
                    "archived": false,
                    "html_url": "https://github.com/cerebellar-ai/backend",
                    "is_selected": false,
                    "synced_at": "2026-12-17T09:30:00Z",
                }),
            ],
        );
    }

    /// Replace the checkpoints with `count` generated ones, to test paging.
    pub fn generate_checkpoints(&mut self, count: usize) {
        self.checkpoints = (0..count)
            .map(|index| {
                checkpoint(
                    &format!("run-{:03}", index / 10),
                    "weights",
                    &format!("{index:05}"),
                    1_000 + index as u64,
                    "2026-11-01T00:00:00Z",
                )
            })
            .collect();
    }

    fn job_is_ready(&mut self, job: &str) -> bool {
        let seen = self.pending_seen.entry(job.to_string()).or_insert(0);
        if *seen < self.pending_answers {
            *seen += 1;
            false
        } else {
            true
        }
    }
}

fn checkpoint(run: &str, kind: &str, name: &str, size: u64, created_at: &str) -> Value {
    let checkpoint_type = if kind == "weights" {
        "training"
    } else {
        "sampler"
    };
    json!({
        "checkpoint_id": format!("{kind}/{name}"),
        "checkpoint_type": checkpoint_type,
        "spine_path": format!("spine://{run}/{kind}/{name}"),
        "training_run_id": run,
        "created_at": created_at,
        "size_bytes": size,
        "public": false,
        "expires_at": null,
        "base_model": "example/base-model",
    })
}

fn default_checkpoints() -> Vec<Value> {
    vec![
        checkpoint(
            "run-a",
            "weights",
            "0001",
            52_428_800,
            "2026-12-01T10:00:00Z",
        ),
        checkpoint(
            "run-a",
            "weights",
            "0002",
            52_428_800,
            "2026-12-02T10:00:00Z",
        ),
        checkpoint(
            "run-a",
            "sampler_weights",
            "final",
            26_214_400,
            "2026-12-03T10:00:00Z",
        ),
        checkpoint(
            "run-b",
            "sampler_weights",
            "final",
            1_536,
            "2026-12-05T08:30:00Z",
        ),
    ]
}

/// The files every mock checkpoint consists of.
pub fn checkpoint_files() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("config.json", b"{\"mock\": true}\n".to_vec()),
        ("weights/part-0000.bin", vec![0xAB; 4096]),
    ]
}

pub fn trace_bytes(session_id: &str) -> Vec<u8> {
    format!("mock trace of session {session_id}\n").into_bytes()
}

pub struct MockServer {
    pub url: String,
    state: Arc<Mutex<State>>,
    server: Arc<Server>,
    worker: Option<JoinHandle<()>>,
}

impl MockServer {
    /// Start on a free port of this machine.
    pub fn start() -> Self {
        Self::start_on("127.0.0.1:0")
    }

    pub fn start_on(address: &str) -> Self {
        let server = Arc::new(Server::http(address).expect("the mock server can bind"));
        let port = server
            .server_addr()
            .to_ip()
            .expect("the mock server listens on an IP address")
            .port();
        let url = format!("http://127.0.0.1:{port}");
        let state = Arc::new(Mutex::new(State::new()));
        let worker = {
            let (server, state, url) = (server.clone(), state.clone(), url.clone());
            std::thread::spawn(move || {
                for request in server.incoming_requests() {
                    handle(request, &state, &url);
                }
            })
        };
        Self {
            url,
            state,
            server,
            worker: Some(worker),
        }
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("the mock state is not poisoned")
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.state().requests.clone()
    }

    /// The requests whose path starts with `prefix`, as "METHOD target".
    pub fn calls(&self, prefix: &str) -> Vec<String> {
        self.requests()
            .iter()
            .filter(|request| request.target.starts_with(prefix))
            .map(|request| format!("{} {}", request.method, request.target))
            .collect()
    }

    /// Serve until the process ends.
    pub fn wait(mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.server.unblock();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Reply {
    status: u16,
    body: Vec<u8>,
    json: bool,
}

fn ok(value: Value) -> Reply {
    Reply {
        status: 200,
        body: value.to_string().into_bytes(),
        json: true,
    }
}

fn no_content() -> Reply {
    Reply {
        status: 204,
        body: Vec::new(),
        json: false,
    }
}

fn error(status: u16, detail: &str) -> Reply {
    Reply {
        status,
        body: json!({"detail": detail}).to_string().into_bytes(),
        json: true,
    }
}

fn bytes(body: Vec<u8>) -> Reply {
    Reply {
        status: 200,
        body,
        json: false,
    }
}

fn handle(mut request: Request, state: &Arc<Mutex<State>>, base_url: &str) {
    let method = request.method().clone();
    let target = request.url().to_string();
    let api_key = request
        .headers()
        .iter()
        .find(|header| header.field.equiv("X-API-Key"))
        .map(|header| header.value.as_str().to_string());
    let content_type = request
        .headers()
        .iter()
        .find(|header| header.field.equiv("Content-Type"))
        .map(|header| header.value.as_str().to_string());
    let mut body = String::new();
    let _ = request.as_reader().read_to_string(&mut body);

    let reply = {
        let mut state = state.lock().expect("the mock state is not poisoned");
        state.requests.push(Recorded {
            method: method.as_str().to_string(),
            target: target.clone(),
            api_key: api_key.clone(),
            body: body.clone(),
        });
        route(
            &mut state,
            &method,
            &target,
            api_key.as_deref(),
            &body,
            content_type.as_deref(),
            base_url,
        )
    };

    let mut response = Response::from_data(reply.body).with_status_code(reply.status);
    if reply.json {
        response.add_header(
            Header::from_bytes("Content-Type", "application/json").expect("a valid header"),
        );
    }
    let _ = request.respond(response);
}

fn route(
    state: &mut State,
    method: &Method,
    target: &str,
    api_key: Option<&str>,
    body: &str,
    content_type: Option<&str>,
    base_url: &str,
) -> Reply {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let segments: Vec<String> = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| percent_decode_str(segment).decode_utf8_lossy().into_owned())
        .collect();
    let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
    let query: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();

    // Download links authorize themselves; a client that sends the API key
    // to them is leaking it.
    if segments.first() == Some(&"_signed") {
        if api_key.is_some() {
            return error(400, "The API key must not be sent to a download link");
        }
        return match (method, &segments[1..]) {
            (Method::Put, ["task-upload", file]) => task_upload(state, file, body, content_type),
            (Method::Get, ["task-file", file]) => match state.task_objects.get(*file) {
                Some(data) => bytes(data.clone()),
                None => error(404, "No such file"),
            },
            _ => signed(&segments[1..]),
        };
    }

    match api_key {
        Some(key) if key == VALID_KEY && !state.revoked_keys.contains(key) => {}
        _ => return error(401, "Invalid API key"),
    }

    let engine = matches!(
        segments.get(1),
        Some(&"checkpoints") | Some(&"training_runs") | Some(&"sessions")
    );
    if engine && !state.engine_available {
        return error(404, "Not Found");
    }

    match (method, segments.as_slice()) {
        (Method::Get, ["v1", "auth", "apikey", "me"]) => ok(json!({
            "key_id": KEY_ID,
            "name": state.key_name,
            "note": "Created for the mock server",
            "details": {
                "org_details": {"id": ORG_ID, "name": state.org_name},
                "user_details": {"id": USER_ID, "email": state.user_email},
            },
        })),
        (Method::Delete, ["v1", "auth", "apikey", "me"]) => {
            state.revoked_keys.insert(VALID_KEY.to_string());
            no_content()
        }
        (Method::Post, ["v1", "outcomes"]) => {
            let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            if parsed["decision_id"] != json!(DECISION_ID) {
                return error(404, "Decision not found.");
            }
            if parsed["reward"].is_null() && parsed["outcome"].is_null() {
                return error(422, "Send the reward, the outcome or both.");
            }
            created(json!({
                "decision_id": DECISION_ID, "model": "model-web", "reward": parsed["reward"],
                "outcome": parsed["outcome"], "recorded_at": "2026-12-12T10:00:00Z",
            }))
        }
        (Method::Get, ["v1", "auth", "whoami"]) => ok(json!({
            "email": state.user_email,
            "user_id": USER_ID,
            "org_id": ORG_ID,
            "org_name": state.org_name,
            "legal_accepted_version": null,
            "legal_accepted_at": null,
            "required_legal_version": "2026-12-19",
        })),
        (Method::Post, ["v1", "auth", "legal", "accept"]) => {
            let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            let version = parsed["version"].as_str().unwrap_or("");
            if version != "2026-12-19" {
                return error(422, "Unsupported legal policy version");
            }
            ok(json!({
                "legal_accepted_version": "2026-12-19",
                "legal_accepted_at": "2026-12-19T08:00:00Z",
                "required_legal_version": "2026-12-19",
            }))
        }
        (Method::Get, ["v1", "orgs"]) => ok(json!({
            "organizations": [{
                "id": ORG_ID,
                "name": state.org_name,
                "kind": "organization",
                "role": "owner",
                "member_count": 2,
                "active": true,
                "created_at": "2026-12-01T00:00:00Z",
            }],
            "pending_invitations": [],
        })),
        (Method::Get, ["v1", "orgs", org_id, "members"]) if *org_id == ORG_ID => ok(json!({
            "organization": {
                "id": ORG_ID,
                "name": state.org_name,
                "kind": "organization",
                "role": "owner",
            },
            "members": [{
                "user_id": USER_ID,
                "email": state.user_email,
                "name": "Ada",
                "avatar_url": null,
                "role": "owner",
                "joined_at": "2026-12-01T00:00:00Z",
                "is_you": true,
            }],
            "invitations": [],
        })),
        (Method::Post, ["v1", "orgs", org_id, "invitations"]) if *org_id == ORG_ID => {
            let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            let email = parsed["email"].as_str().unwrap_or("bob@example.com");
            let role = parsed["role"].as_str().unwrap_or("member");
            created(json!({
                "invitation": {
                    "id": "inv-0001",
                    "organization_id": ORG_ID,
                    "email": email,
                    "role": role,
                    "invited_by_email": state.user_email,
                    "invited_by_name": "Ada",
                    "created_at": "2026-12-18T10:00:00Z",
                    "expires_at": "2026-12-25T10:00:00Z",
                },
                "invite_token": "tok_test_1234567890",
                "invite_url": "https://cerebellar.si/invite/tok_test_1234567890",
            }))
        }
        (Method::Delete, ["v1", "orgs", org_id, "invitations", "inv-0001"])
            if *org_id == ORG_ID =>
        {
            no_content()
        }
        (Method::Get, ["v1", "billing", "balance"]) => ok(json!({
            "currency": "USD",
            "balance_micros": state.balance_micros,
            "balance_usd": format!("{}.{:02}", state.balance_micros / 1_000_000, state.balance_micros % 1_000_000 / 10_000),
        })),
        (Method::Get, ["v1", "billing", "prices"]) => ok(json!({
            "prices": [
                {"gpu_type": "mock-gpu-large", "usd_micros_per_gpu_hour": 2_500_000, "usd_per_gpu_hour": "2.50", "active": true},
                {"gpu_type": "mock-gpu-small", "usd_micros_per_gpu_hour": 1_000_000, "usd_per_gpu_hour": "1.00", "active": true},
                {"gpu_type": "mock-gpu-retired", "usd_micros_per_gpu_hour": 750_000, "usd_per_gpu_hour": "0.75", "active": false},
            ],
        })),
        (Method::Get, ["v1", "billing", "usage"]) => usage(state, &query),
        (Method::Get, ["v1", "checkpoints", "storage"]) => storage(state),
        (Method::Get, ["v1", "checkpoints"]) => list_all(state, &query),
        (Method::Get, ["v1", "training_runs", run, "checkpoints"]) => {
            let checkpoints: Vec<Value> = state
                .checkpoints
                .iter()
                .filter(|checkpoint| checkpoint["training_run_id"] == *run)
                .cloned()
                .collect();
            if checkpoints.is_empty() {
                return error(404, "Training run not found");
            }
            ok(json!({"checkpoints": checkpoints}))
        }
        (_, ["v1", "training_runs", run, "checkpoints", kind, name, rest @ ..]) => {
            let path = format!("spine://{run}/{kind}/{name}");
            checkpoint_route(state, method, &path, rest, body, base_url)
        }
        (Method::Get, ["v1", "sessions", session, "trace_export"]) => match *session {
            "missing" => error(404, "Session not found"),
            "broken" => {
                ok(json!({"status": "failed", "error": "The session has no recorded requests"}))
            }
            session => {
                if state.job_is_ready(&format!("trace:{session}")) {
                    ok(json!({
                        "status": "ready",
                        "url": format!("{base_url}/_signed/trace/{session}?signature=mock"),
                        "expires_at": in_seconds(3600),
                    }))
                } else {
                    ok(json!({"status": "pending"}))
                }
            }
        },
        (Method::Get, ["v1", "worlds"]) => ok(json!({"worlds": [
            {"id":"city","name":"City","description":"Deliver parcels.","device":"hidden"},
            {"id":"bad","name":"Skip","description":"Use /tmp/experience.cpp"},
        ], "algorithm": "hidden"})),
        (_, ["v1", "tasks" | "experiences", rest @ ..]) => {
            tasks(state, method, rest, body, base_url)
        }
        (_, ["v1", "runs", rest @ ..]) => runs(state, method, rest, body, &query),
        (_, ["v1", "models", rest @ ..]) => models(state, method, rest, body),
        (_, ["v1", "github", rest @ ..]) => github_routes(state, method, rest, body, &query),
        (Method::Post, ["v1", "chat", "completions"]) => chat(state, body),
        _ => error(404, "Not Found"),
    }
}

fn created(value: Value) -> Reply {
    Reply {
        status: 201,
        ..ok(value)
    }
}

/// A task as the list shows it: with counts of its ready files, without them.
fn summary(task: &Value, with_files: bool) -> Value {
    let mut task = task.clone();
    let ready: Vec<&Value> = task["files"]
        .as_array()
        .map(|files| files.iter().filter(|f| f["status"] == "ready").collect())
        .unwrap_or_default();
    let count = ready.len();
    let total: u64 = ready.iter().filter_map(|f| f["size_bytes"].as_u64()).sum();
    task["file_count"] = json!(count);
    task["total_bytes"] = json!(total);
    if !with_files {
        task.as_object_mut()
            .expect("a task is an object")
            .remove("files");
    }
    task
}

/// The OpenAI-compatible route: a question in words, answered from a served model's decision.
fn chat(state: &mut State, body: &str) -> Reply {
    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let id = parsed["model"].as_str().unwrap_or("");
    let Some(model) = state.models.iter().find(|m| m["id"] == id) else {
        return error(
            404,
            "The model does not exist or you do not have access to it.",
        );
    };
    if model["serving"]["status"] != "on" {
        return error(
            409,
            "The model is not being served. Start serving it first.",
        );
    }
    if model["serving"]["chat"] != true {
        return error(409, "This model answers decisions only.");
    }
    ok(json!({
        "id": "chatcmpl-1", "object": "chat.completion", "created": 1_797_000_000, "model": id,
        "choices": [{"index": 0, "finish_reason": "stop", "message": {
            "role": "assistant", "content": "Order 3 cases: stock is low for the second day."}}],
        "decision": {"action": {"order_cases": 3}, "confidence": 0.82, "value": -1.4,
                     "alternatives": [{"action": {"order_cases": 3}, "probability": 0.82}]},
    }))
}

/// Trained models: read, renamed, served, asked and deleted as the API does it.
fn models(state: &mut State, method: &Method, rest: &[&str], body: &str) -> Reply {
    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    if let (Method::Get, []) = (method, rest) {
        let models: Vec<Value> = state.models.iter().rev().cloned().collect();
        return ok(json!({"models": models, "serving_open": state.serving_open}));
    }
    let Some(id) = rest.first() else {
        return error(404, "Not Found");
    };
    let open = state.serving_open;
    let Some(index) = state.models.iter().position(|m| m["id"] == *id) else {
        return error(404, "Model not found.");
    };
    let model = &mut state.models[index];
    match (method, &rest[1..]) {
        (Method::Get, []) => ok(model.clone()),
        (Method::Patch, []) => match parsed["name"].as_str() {
            Some(name) if !name.trim().is_empty() => {
                model["name"] = json!(name.trim());
                ok(model.clone())
            }
            _ => error(422, "name: Field required"),
        },
        (Method::Delete, []) => {
            if model["serving"]["status"] != "off" {
                return error(409, "Stop serving the model before deleting it.");
            }
            state.models.remove(index);
            no_content()
        }
        (Method::Post, ["serve"]) => {
            if !open {
                return error(403, "Serving is not open yet.");
            }
            if model["evaluation"]["verdict"] != "better" {
                return error(
                    409,
                    "This model did not beat the current method, so it is not served.",
                );
            }
            model["serving"]["status"] = json!("starting");
            ok(model.clone())
        }
        (Method::Post, ["stop"]) => {
            if model["serving"]["status"] == "off" {
                return error(409, "The model is not being served.");
            }
            model["serving"]["status"] = json!("off");
            ok(model.clone())
        }
        (Method::Post, ["decide"]) => {
            if model["serving"]["status"] != "on" {
                return error(
                    409,
                    "The model is not being served. Start serving it first.",
                );
            }
            if !parsed["state"].is_object() {
                return error(422, "state: Input should be a valid dictionary");
            }
            if parsed["state"]["stock"].as_i64().is_some_and(|s| s > 40) {
                return error(
                    422,
                    "The state is not in the form this model takes: stock must be between 0 and 40",
                );
            }
            let top = json!([
                {"action": {"order_cases": 3}, "probability": 0.82},
                {"action": {"order_cases": 2}, "probability": 0.11},
            ]);
            let fast = parsed["effort"] == json!("fast");
            let mut decision = json!({
                "model": id, "decision_id": DECISION_ID, "action": {"order_cases": 3},
                "confidence": 0.82, "alternatives": top, "policy_top": top, "value": -1.4,
                "latency_ms": if fast { 0.4 } else { 12.4 },
            });
            if !parsed["taken"].is_null() {
                decision["agrees_with_taken"] = json!(parsed["taken"] == decision["action"]);
            }
            ok(decision)
        }
        _ => error(404, "Not Found"),
    }
}

fn runs(
    state: &mut State,
    method: &Method,
    rest: &[&str],
    body: &str,
    query: &HashMap<String, String>,
) -> Reply {
    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    match (method, rest) {
        (Method::Get, []) => {
            let task = query.get("task_id").map(String::as_str);
            let runs: Vec<Value> = state
                .runs
                .iter()
                .rev()
                .filter(|run| task.is_none_or(|t| run["task_id"] == t))
                .cloned()
                .collect();
            ok(json!({"runs": runs, "training_open": state.training_open}))
        }
        (Method::Post, []) => {
            if !state.training_open {
                return error(403, "Training is not open yet.");
            }
            let Some(task_id) = parsed["task_id"].as_str() else {
                return error(422, "task_id: Field required");
            };
            let Some(task) = state.tasks.iter().find(|task| task["id"] == task_id) else {
                return error(404, "Task not found.");
            };
            let run = json!({
                "id": format!("run-{}", state.runs.len() + 1), "task_id": task_id,
                "task_name": task["name"], "status": "queued", "stage": "queued", "progress": 0,
                "message": "Waiting to start.", "max_gpu_hours": parsed["max_gpu_hours"].as_str().and_then(|h| h.parse::<f64>().ok()),
                "profile": parsed["profile"].as_str().unwrap_or("balanced"),
                "cancel_requested": false, "result": null, "stages": [], "created_via": "api_key",
                "created_by": USER_EMAIL, "created_at": "2026-12-11T10:00:00Z", "started_at": null,
                "finished_at": null, "updated_at": "2026-12-11T10:00:00Z",
            });
            let mut run = run;
            if let Some(world) = parsed.get("world_id") {
                run["world_id"] = world.clone();
                run["optimizer"] = json!("hidden");
                run["message"] = json!("Loading lanes.so");
            }
            state.runs.push(run.clone());
            created(run)
        }
        (Method::Get, [id]) => {
            let steps = state.run_steps.clone();
            let metrics_steps = state.run_metrics_steps.clone();
            let ends = state.run_ends.clone();
            let Some(run) = state.runs.iter_mut().find(|run| run["id"] == *id) else {
                return error(404, "Run not found.");
            };
            let seen = run["_seen"].as_u64().unwrap_or(0) as usize;
            let over = matches!(
                run["status"].as_str(),
                Some("succeeded" | "failed" | "cancelled")
            );
            if !over && run["_scripted"] != json!(false) {
                if let Some((stage, progress, message)) = steps.get(seen) {
                    run["status"] = json!("running");
                    run["stage"] = json!(stage);
                    run["progress"] = json!(progress);
                    run["message"] = json!(message);
                    if run["started_at"].is_null() {
                        run["started_at"] = json!("2026-12-11T10:00:05Z");
                    }
                    if let Some(m) = metrics_steps.get(seen) {
                        run["metrics"] = m.clone();
                    }
                } else if !steps.is_empty() {
                    run["status"] = json!(ends.0);
                    run["stage"] = json!("done");
                    if ends.0 == "succeeded" {
                        run["progress"] = json!(100);
                    }
                    run["message"] = json!(ends.1);
                    run["result"] = ends.2;
                    if let Some(m) = metrics_steps.get(seen).or_else(|| metrics_steps.last()) {
                        run["metrics"] = m.clone();
                    }
                    let finished_at = run["started_at"]
                        .as_str()
                        .filter(|s| *s != "2026-12-11T10:00:05Z")
                        .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
                        .map(|start| {
                            let secs = run["metrics"]["wall_seconds"]
                                .as_f64()
                                .unwrap_or(600.0)
                                .round() as i64;
                            let end =
                                (start + Duration::seconds(secs)).to_offset(time::UtcOffset::UTC);
                            format!(
                                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
                                end.year(),
                                u8::from(end.month()),
                                end.day(),
                                end.hour(),
                                end.minute(),
                                end.second()
                            )
                        })
                        .unwrap_or_else(|| "2026-12-11T10:20:00Z".into());
                    run["finished_at"] = json!(finished_at);
                }
                run["_seen"] = json!(seen + 1);
            }
            let mut shown = run.clone();
            let fields = shown.as_object_mut().expect("a run is an object");
            fields.remove("_seen");
            fields.remove("_scripted");
            ok(shown)
        }
        (Method::Post, [id, "cancel"]) => {
            let Some(run) = state.runs.iter_mut().find(|run| run["id"] == *id) else {
                return error(404, "Run not found.");
            };
            match run["status"].as_str() {
                Some("queued") => {
                    run["status"] = json!("cancelled");
                    run["stage"] = json!("done");
                    run["message"] = json!("Cancelled before it started.");
                }
                Some("running") => run["cancel_requested"] = json!(true),
                _ => return error(409, "The run has already finished."),
            }
            run["_scripted"] = json!(false);
            ok(run.clone())
        }
        _ => error(404, "Not Found"),
    }
}

fn tasks(state: &mut State, method: &Method, rest: &[&str], body: &str, base_url: &str) -> Reply {
    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    if rest.is_empty() {
        return match method {
            Method::Get => ok(
                json!({"tasks": state.tasks.iter().rev().map(|t| summary(t, false)).collect::<Vec<_>>()}),
            ),
            Method::Post => {
                let Some(goal) = parsed["goal"]
                    .as_str()
                    .or_else(|| parsed["prompt"].as_str())
                    .filter(|g| !g.trim().is_empty())
                else {
                    return error(422, "goal: Field required");
                };
                state.next_task += 1;
                let mut task = json!({
                    "id": format!("task-{}", state.next_task),
                    "name": parsed["name"].as_str().unwrap_or(goal),
                    "goal": goal,
                    "created_via": "api_key",
                    "created_by": "ada@example.com",
                    "created_at": "2026-12-11T10:00:00Z",
                    "updated_at": "2026-12-11T10:00:00Z",
                    "files": [],
                });
                for key in ["success", "current_method", "constraints", "instructions"] {
                    task[key] = parsed.get(key).cloned().unwrap_or(Value::Null);
                }
                if let Some(world) = parsed.get("world_id") {
                    task["world_id"] = world.clone();
                    task["precision"] = json!("hidden");
                }
                state.tasks.push(task.clone());
                created(summary(&task, true))
            }
            _ => error(405, "Method Not Allowed"),
        };
    }
    let Some(index) = state.tasks.iter().position(|t| t["id"] == rest[0]) else {
        return error(404, "Task not found.");
    };
    let file_index = |state: &State, id: &str| {
        state.tasks[index]["files"]
            .as_array()
            .and_then(|files| files.iter().position(|f| f["id"] == id))
    };
    match (method, &rest[1..]) {
        (Method::Get, []) => ok(summary(&state.tasks[index], true)),
        (Method::Patch, []) => {
            for (key, value) in parsed.as_object().into_iter().flatten() {
                let blank = value.as_str().is_some_and(|text| text.trim().is_empty());
                state.tasks[index][key] = if blank { Value::Null } else { value.clone() };
            }
            state.tasks[index]["updated_at"] = json!("2026-12-11T11:00:00Z");
            ok(summary(&state.tasks[index], true))
        }
        (Method::Delete, []) => {
            let task = state.tasks.remove(index);
            for file in task["files"].as_array().into_iter().flatten() {
                state.task_objects.remove(file["id"].as_str().unwrap_or(""));
            }
            no_content()
        }
        (Method::Post, ["files"]) => {
            let (name, kind) = (
                parsed["name"].as_str().unwrap_or(""),
                parsed["kind"].as_str().unwrap_or("data"),
            );
            let files = state.tasks[index]["files"].as_array().expect("files");
            if files.iter().any(|f| f["name"] == name && f["kind"] == kind) {
                return error(
                    409,
                    "This task already has a file with that name; delete it first.",
                );
            }
            state.next_task += 1;
            let id = format!("file-{}", state.next_task);
            let content_type = parsed["content_type"]
                .as_str()
                .unwrap_or("application/octet-stream");
            let file = json!({
                "id": id,
                "kind": kind,
                "name": state.unsafe_task_file_name.take().unwrap_or_else(|| name.to_string()),
                "size_bytes": parsed["size_bytes"],
                "content_type": content_type,
                "status": "pending",
                "created_via": "api_key",
                "created_at": "2026-12-11T10:00:00Z",
                "uploaded_at": null,
            });
            state.tasks[index]["files"]
                .as_array_mut()
                .expect("files")
                .push(file.clone());
            created(json!({
                "file": file,
                "upload": {
                    "method": "PUT",
                    "url": format!("{base_url}/_signed/task-upload/{id}"),
                    "headers": {"Content-Length": parsed["size_bytes"].to_string(), "Content-Type": content_type},
                    "expires_at": in_seconds(900),
                },
            }))
        }
        (Method::Post, ["files", id, "complete"]) => {
            let Some(at) = file_index(state, id) else {
                return error(404, "File not found.");
            };
            let size = state.tasks[index]["files"][at]["size_bytes"].as_u64();
            match state.task_objects.get(*id) {
                None => error(409, "The file has not been uploaded yet."),
                Some(data) if Some(data.len() as u64) != size => {
                    error(409, "The uploaded file is not the size that was reserved.")
                }
                Some(_) => {
                    let file = &mut state.tasks[index]["files"][at];
                    file["status"] = json!("ready");
                    file["uploaded_at"] = json!("2026-12-11T10:00:05Z");
                    ok(file.clone())
                }
            }
        }
        (Method::Get, ["files", id, "download"]) => match file_index(state, id) {
            Some(_) => ok(
                json!({"url": format!("{base_url}/_signed/task-file/{id}"), "expires_at": in_seconds(300)}),
            ),
            None => error(404, "File not found."),
        },
        (Method::Delete, ["files", id]) => match file_index(state, id) {
            Some(at) => {
                state.tasks[index]["files"]
                    .as_array_mut()
                    .expect("files")
                    .remove(at);
                state.task_objects.remove(*id);
                no_content()
            }
            None => error(404, "File not found."),
        },
        _ => error(404, "Not Found"),
    }
}

/// Storage accepts an upload only as it was signed: that size, that content type.
fn task_upload(state: &mut State, file_id: &str, body: &str, content_type: Option<&str>) -> Reply {
    if state.uploads_fail {
        return error(403, "Request has expired");
    }
    let reserved = state
        .tasks
        .iter()
        .flat_map(|task| task["files"].as_array().into_iter().flatten())
        .find(|file| file["id"] == file_id);
    match reserved {
        Some(file)
            if file["size_bytes"].as_u64() == Some(body.len() as u64)
                && file["content_type"].as_str() == content_type =>
        {
            state
                .task_objects
                .insert(file_id.to_string(), body.as_bytes().to_vec());
            ok(json!({}))
        }
        Some(_) => error(403, "SignatureDoesNotMatch"),
        None => error(404, "No such file"),
    }
}

fn checkpoint_route(
    state: &mut State,
    method: &Method,
    path: &str,
    rest: &[&str],
    body: &str,
    base_url: &str,
) -> Reply {
    let Some(index) = state
        .checkpoints
        .iter()
        .position(|checkpoint| checkpoint["spine_path"] == path)
    else {
        return error(404, "Checkpoint not found");
    };
    match (method, rest) {
        (Method::Get, []) => ok(state.checkpoints[index].clone()),
        (Method::Delete, []) => {
            if state.failing_deletes.contains(path) {
                return error(500, "Storage is unavailable");
            }
            state.checkpoints.remove(index);
            no_content()
        }
        (Method::Post, ["publish"]) => {
            state.checkpoints[index]["public"] = json!(true);
            no_content()
        }
        (Method::Delete, ["publish"]) => {
            state.checkpoints[index]["public"] = json!(false);
            no_content()
        }
        (Method::Put, ["ttl"]) => {
            let Ok(body) = serde_json::from_str::<Value>(body) else {
                return error(422, "The body is not JSON");
            };
            match body.get("ttl_seconds") {
                Some(Value::Null) => {
                    state.checkpoints[index]["expires_at"] = Value::Null;
                    no_content()
                }
                Some(Value::Number(seconds))
                    if seconds
                        .as_i64()
                        .is_some_and(|s| (MIN_TTL_SECONDS..=MAX_TTL_SECONDS).contains(&s)) =>
                {
                    state.checkpoints[index]["expires_at"] =
                        json!(in_seconds(seconds.as_i64().unwrap_or(0)));
                    no_content()
                }
                _ => error(
                    422,
                    &format!("ttl_seconds must be between {MIN_TTL_SECONDS} and {MAX_TTL_SECONDS}, or null"),
                ),
            }
        }
        (Method::Get, ["files"]) => {
            if !state.job_is_ready(&format!("files:{path}")) {
                return ok(json!({"status": "pending"}));
            }
            let location = path.trim_start_matches("spine://");
            let mut files: Vec<Value> = checkpoint_files()
                .iter()
                .map(|(name, data)| {
                    json!({
                        "path": name,
                        "size_bytes": data.len(),
                        "url": format!("{base_url}/_signed/files/{location}/{name}?signature=mock"),
                    })
                })
                .collect();
            if let Some(unsafe_path) = &state.unsafe_file_path {
                files.push(json!({
                    "path": unsafe_path,
                    "size_bytes": 1,
                    "url": format!("{base_url}/_signed/files/{location}/config.json?signature=mock"),
                }));
            }
            let lifetime = if state.links_expire_soon { 60 } else { 3600 };
            ok(json!({"status": "ready", "files": files, "expires_at": in_seconds(lifetime)}))
        }
        _ => error(404, "Not Found"),
    }
}

fn signed(segments: &[&str]) -> Reply {
    match segments {
        ["trace", session] => bytes(trace_bytes(session)),
        ["files", _run, _kind, _name, file @ ..] => {
            let wanted = file.join("/");
            match checkpoint_files()
                .into_iter()
                .find(|(name, _)| *name == wanted)
            {
                Some((_, data)) => bytes(data),
                None => error(404, "No such file"),
            }
        }
        _ => error(404, "Not Found"),
    }
}

fn list_all(state: &State, query: &HashMap<String, String>) -> Reply {
    let number = |name: &str, default: usize| -> Option<usize> {
        match query.get(name) {
            Some(raw) => raw.parse().ok(),
            None => Some(default),
        }
    };
    let (Some(limit), Some(offset)) = (number("limit", 100), number("offset", 0)) else {
        return error(422, "limit and offset must be whole numbers");
    };
    if !(1..=1000).contains(&limit) {
        return error(422, "limit must be between 1 and 1000");
    }
    // Newest first.
    let mut all = state.checkpoints.clone();
    all.sort_by(|a, b| {
        b["created_at"]
            .as_str()
            .cmp(&a["created_at"].as_str())
            .then(a["spine_path"].as_str().cmp(&b["spine_path"].as_str()))
    });
    let page: Vec<Value> = all.iter().skip(offset).take(limit).cloned().collect();
    ok(json!({
        "checkpoints": page,
        "cursor": {"offset": offset, "limit": limit, "total_count": all.len()},
    }))
}

fn storage(state: &State) -> Reply {
    if state.checkpoints.is_empty() {
        return ok(json!({"as_of": "2026-12-10T12:00:00Z", "rows": []}));
    }
    let size: u64 = state
        .checkpoints
        .iter()
        .filter_map(|checkpoint| checkpoint["size_bytes"].as_u64())
        .sum();
    ok(json!({
        "as_of": "2026-12-10T12:00:00Z",
        "rows": [{
            "user_id": USER_ID,
            "user_email": USER_EMAIL,
            "checkpoint_count": state.checkpoints.len(),
            "size_bytes": size,
        }],
    }))
}

fn usage(state: &State, query: &HashMap<String, String>) -> Reply {
    let instant = |name: &str| -> Result<OffsetDateTime, Reply> {
        let raw = query
            .get(name)
            .ok_or_else(|| error(422, &format!("{name} is required")))?;
        let parsed = OffsetDateTime::parse(raw, &Rfc3339)
            .map_err(|_| error(422, &format!("{name} must be an RFC 3339 timestamp")))?;
        if parsed.minute() != 0 || parsed.second() != 0 || parsed.nanosecond() != 0 {
            return Err(error(
                422,
                &format!("{name} must be on a UTC hour boundary"),
            ));
        }
        Ok(parsed)
    };
    let (start, end) = match (instant("starting_on"), instant("ending_before")) {
        (Ok(start), Ok(end)) => (start, end),
        (Err(reply), _) | (_, Err(reply)) => return reply,
    };
    if end <= start || end - start > Duration::days(14) {
        return error(422, "The window must be between one hour and 14 days long");
    }
    let hour = |offset: i64| rfc3339(start + Duration::hours(offset));
    let rows = if state.usage_is_empty {
        json!([])
    } else {
        json!([
            {
                "hour": hour(0), "usage_type": "training", "gpu_type": "mock-gpu-large",
                "base_model": "example/base-model", "session_id": "sess-0001",
                "user_id": USER_ID, "user_email": USER_EMAIL,
                "gpu_milliseconds": 3_600_000, "gpu_hours": "1.000000",
                "usd_per_gpu_hour": "2.50", "cost_micros": 2_500_000, "cost_usd": "2.500000",
            },
            {
                "hour": hour(1), "usage_type": "training", "gpu_type": "mock-gpu-large",
                "base_model": "example/base-model", "session_id": "sess-0001",
                "user_id": USER_ID, "user_email": USER_EMAIL,
                "gpu_milliseconds": 1_800_000, "gpu_hours": "0.500000",
                "usd_per_gpu_hour": "2.50", "cost_micros": 1_250_000, "cost_usd": "1.250000",
            },
            {
                "hour": hour(1), "usage_type": "sampling", "gpu_type": "mock-gpu-small",
                "base_model": null, "session_id": null,
                "user_id": USER_ID, "user_email": USER_EMAIL,
                "gpu_milliseconds": 900_000, "gpu_hours": "0.250000",
                "usd_per_gpu_hour": "1.00", "cost_micros": 250_000, "cost_usd": "0.250000",
            },
        ])
    };
    ok(json!({
        "starting_on": rfc3339(start),
        "ending_before": rfc3339(end),
        "rows": rows,
    }))
}

fn rfc3339(instant: OffsetDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        instant.year(),
        u8::from(instant.month()),
        instant.day(),
        instant.hour(),
        instant.minute(),
        instant.second()
    )
}

fn in_seconds(seconds: i64) -> String {
    rfc3339(OffsetDateTime::now_utc() + Duration::seconds(seconds))
}

fn github_enrich_inst(state: &State, inst: &Value) -> Value {
    let mut obj = inst.clone();
    let id = inst["installation_id"].as_u64().unwrap_or(0);
    let repos = state.github_repos.get(&id);
    let total = repos.map_or(0, Vec::len);
    let selected = repos.map_or(0, |list| {
        list.iter()
            .filter(|r| r["is_selected"].as_bool().unwrap_or(false))
            .count()
    });
    obj["repo_count"] = json!(total);
    obj["selected_repo_count"] = json!(selected);
    obj
}

fn github_active_id(state: &State) -> Option<u64> {
    state
        .github_installations
        .iter()
        .find(|inst| inst["is_active"].as_bool().unwrap_or(false))
        .and_then(|inst| inst["installation_id"].as_u64())
}

fn github_routes(
    state: &mut State,
    method: &Method,
    rest: &[&str],
    body: &str,
    query: &HashMap<String, String>,
) -> Reply {
    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    match (method, rest) {
        (Method::Get, ["status"]) => {
            let mut installations: Vec<Value> = state
                .github_installations
                .iter()
                .map(|inst| github_enrich_inst(state, inst))
                .collect();
            installations.sort_by(|a, b| {
                let a_act = !a["is_active"].as_bool().unwrap_or(false);
                let b_act = !b["is_active"].as_bool().unwrap_or(false);
                let a_login = a["account_login"]
                    .as_str()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let b_login = b["account_login"]
                    .as_str()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                (a_act, a_login).cmp(&(b_act, b_login))
            });
            let active_id = github_active_id(state);
            let selected_repos: Vec<Value> = active_id
                .and_then(|id| state.github_repos.get(&id))
                .map(|list| {
                    list.iter()
                        .filter(|r| r["is_selected"].as_bool().unwrap_or(false))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            ok(json!({
                "configured": state.github_configured,
                "connected": !installations.is_empty(),
                "app_slug": "cerebellar",
                "bot_login": "cerebellar[bot]",
                "bot_id": 370_317_400u64,
                "bot_email": "370317400+cerebellar[bot]@users.noreply.github.com",
                "coauthor_trailer": "Co-authored-by: cerebellar[bot] <370317400+cerebellar[bot]@users.noreply.github.com>",
                "install_url": "https://github.com/apps/cerebellar/installations/new",
                "installations": installations,
                "active_installation_id": active_id,
                "selected_repo_count": selected_repos.len(),
                "selected_repos": selected_repos,
            }))
        }
        (Method::Post, ["connect"]) => {
            if !state.github_configured {
                return error(503, "GitHub integration is not configured.");
            }
            state.next_github_state += 1;
            let token = format!("ghstate-{:016}", state.next_github_state);
            let source = parsed["source"].as_str().unwrap_or("cli").to_string();
            state
                .github_connect_states
                .insert(token.clone(), (source, 0));
            created(json!({
                "state": token,
                "install_url": format!("https://github.com/apps/cerebellar/installations/new?state={token}"),
                "expires_at": in_seconds(900),
            }))
        }
        (Method::Get, ["connect", token]) => {
            let Some((source, polls)) = state.github_connect_states.get_mut(*token) else {
                return error(404, "GitHub connection state not found.");
            };
            let source = source.clone();
            if *polls < state.pending_answers {
                *polls += 1;
                return ok(json!({
                    "status": "pending",
                    "source": source,
                    "redirect_to": null,
                    "installation": null,
                    "error": null,
                }));
            }
            if let Some(err) = state.github_connect_error.clone() {
                return ok(json!({
                    "status": "failed",
                    "source": source,
                    "redirect_to": null,
                    "installation": null,
                    "error": err,
                }));
            }
            let (inst, repos) = state.github_connect_result.clone().unwrap_or_else(|| {
                (
                    json!({
                        "installation_id": 3003,
                        "account_id": 5003,
                        "account_login": "acme-ai",
                        "account_type": "Organization",
                        "account_avatar_url": "https://avatars.githubusercontent.com/u/5003?v=4",
                        "manage_url": "https://github.com/organizations/acme-ai/settings/installations/3003",
                        "repository_selection": "selected",
                        "permissions": {"contents": "write", "metadata": "read"},
                        "suspended_at": null,
                        "is_active": true,
                        "created_at": "2026-12-17T11:00:00Z",
                        "updated_at": "2026-12-17T11:00:00Z",
                    }),
                    vec![json!({
                        "repo_id": 301,
                        "installation_id": 3003,
                        "full_name": "acme-ai/core",
                        "name": "core",
                        "owner_login": "acme-ai",
                        "default_branch": "main",
                        "private": true,
                        "archived": false,
                        "html_url": "https://github.com/acme-ai/core",
                        "is_selected": false,
                        "synced_at": "2026-12-17T11:00:00Z",
                    })],
                )
            });
            let inst_id = inst["installation_id"].as_u64().unwrap_or(3003);
            for existing in &mut state.github_installations {
                existing["is_active"] = json!(false);
            }
            if let Some(slot) = state
                .github_installations
                .iter_mut()
                .find(|i| i["installation_id"].as_u64() == Some(inst_id))
            {
                *slot = inst.clone();
                slot["is_active"] = json!(true);
            } else {
                let mut added = inst.clone();
                added["is_active"] = json!(true);
                state.github_installations.push(added);
            }
            state.github_repos.insert(inst_id, repos);
            let enriched = state
                .github_installations
                .iter()
                .find(|i| i["installation_id"].as_u64() == Some(inst_id))
                .map(|i| github_enrich_inst(state, i))
                .unwrap_or(inst);
            ok(json!({
                "status": "completed",
                "source": source,
                "redirect_to": null,
                "installation": enriched,
                "error": null,
            }))
        }
        (Method::Patch, ["installations", raw_id]) => {
            let Ok(target_id) = raw_id.parse::<u64>() else {
                return error(404, "GitHub installation not found.");
            };
            if parsed["is_active"] != json!(true) {
                return error(422, "is_active must be true");
            }
            if !state
                .github_installations
                .iter()
                .any(|i| i["installation_id"].as_u64() == Some(target_id))
            {
                return error(404, "GitHub installation not found.");
            }
            for inst in &mut state.github_installations {
                inst["is_active"] = json!(inst["installation_id"].as_u64() == Some(target_id));
            }
            let inst = state
                .github_installations
                .iter()
                .find(|i| i["installation_id"].as_u64() == Some(target_id))
                .map(|i| github_enrich_inst(state, i))
                .unwrap();
            ok(json!({
                "installation": inst,
                "active_installation_id": target_id,
            }))
        }
        (Method::Delete, ["installations", raw_id]) => {
            let Ok(target_id) = raw_id.parse::<u64>() else {
                return error(404, "GitHub installation not found.");
            };
            let Some(pos) = state
                .github_installations
                .iter()
                .position(|i| i["installation_id"].as_u64() == Some(target_id))
            else {
                return error(404, "GitHub installation not found.");
            };
            state.github_installations.remove(pos);
            state.github_repos.remove(&target_id);
            if github_active_id(state).is_none() {
                if let Some(first) = state.github_installations.first_mut() {
                    first["is_active"] = json!(true);
                }
            }
            let active = github_active_id(state);
            ok(json!({
                "disconnected_installation_id": target_id,
                "active_installation_id": active,
                "connected": active.is_some(),
            }))
        }
        (Method::Get, ["repos"]) => {
            let target_id = query
                .get("installation_id")
                .and_then(|s| s.parse::<u64>().ok())
                .or_else(|| github_active_id(state));
            let Some(inst_id) = target_id else {
                return error(404, "No active GitHub installation connected.");
            };
            let Some(inst) = state
                .github_installations
                .iter()
                .find(|i| i["installation_id"].as_u64() == Some(inst_id))
                .cloned()
            else {
                return error(404, "GitHub installation not found.");
            };
            let enriched = github_enrich_inst(state, &inst);
            let needle = query
                .get("q")
                .map(|q| q.trim().to_ascii_lowercase())
                .unwrap_or_default();
            let selected_only = query
                .get("selected_only")
                .map(|v| matches!(v.as_str(), "true" | "1"))
                .unwrap_or(false);
            let mut repos: Vec<Value> = state
                .github_repos
                .get(&inst_id)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|r| !selected_only || r["is_selected"].as_bool().unwrap_or(false))
                .filter(|r| {
                    needle.is_empty()
                        || r["full_name"]
                            .as_str()
                            .unwrap_or("")
                            .to_ascii_lowercase()
                            .contains(&needle)
                        || r["name"]
                            .as_str()
                            .unwrap_or("")
                            .to_ascii_lowercase()
                            .contains(&needle)
                })
                .collect();
            repos.sort_by(|a, b| {
                a["full_name"]
                    .as_str()
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .cmp(&b["full_name"].as_str().unwrap_or("").to_ascii_lowercase())
            });
            ok(json!({
                "installation": enriched,
                "manage_url": inst["manage_url"],
                "repos": repos,
                "total_count": enriched["repo_count"],
                "selected_count": enriched["selected_repo_count"],
            }))
        }
        (Method::Post, ["repos", "sync"]) => {
            if !state.github_configured {
                return error(503, "GitHub integration is not configured.");
            }
            let target_id = parsed["installation_id"]
                .as_u64()
                .or_else(|| {
                    query
                        .get("installation_id")
                        .and_then(|s| s.parse::<u64>().ok())
                })
                .or_else(|| github_active_id(state));
            let Some(inst_id) = target_id else {
                return error(404, "No active GitHub installation connected.");
            };
            let Some(inst) = state
                .github_installations
                .iter()
                .find(|i| i["installation_id"].as_u64() == Some(inst_id))
                .cloned()
            else {
                return error(404, "GitHub installation not found.");
            };
            if let Some(extra) = state.github_sync_added_repo.take() {
                let entry = state.github_repos.entry(inst_id).or_default();
                let rid = extra["repo_id"].as_u64();
                if !entry.iter().any(|r| r["repo_id"].as_u64() == rid) {
                    entry.push(extra);
                }
            }
            let mut repos = state
                .github_repos
                .get(&inst_id)
                .cloned()
                .unwrap_or_default();
            repos.sort_by(|a, b| {
                a["full_name"]
                    .as_str()
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .cmp(&b["full_name"].as_str().unwrap_or("").to_ascii_lowercase())
            });
            let enriched = github_enrich_inst(state, &inst);
            ok(json!({
                "installation": enriched,
                "manage_url": inst["manage_url"],
                "repos": repos,
                "total_count": enriched["repo_count"],
                "selected_count": enriched["selected_repo_count"],
                "synced_at": rfc3339(OffsetDateTime::now_utc()),
            }))
        }
        (Method::Put, ["repos", "selection"]) => {
            let target_id = parsed["installation_id"]
                .as_u64()
                .or_else(|| github_active_id(state));
            let Some(inst_id) = target_id else {
                return error(404, "No active GitHub installation connected.");
            };
            if !state
                .github_installations
                .iter()
                .any(|i| i["installation_id"].as_u64() == Some(inst_id))
            {
                return error(404, "GitHub installation not found.");
            }
            let by_ids = parsed.get("repo_ids").and_then(Value::as_array);
            let by_names = parsed.get("full_names").and_then(Value::as_array);
            if by_ids.is_some() == by_names.is_some() {
                return error(422, "Provide either repo_ids or full_names, not both.");
            }
            let repos = state.github_repos.entry(inst_id).or_default();
            let mut selected_ids = HashSet::new();
            if let Some(ids) = by_ids {
                for item in ids {
                    let Some(rid) = item.as_u64() else {
                        return error(422, "Invalid repo_id");
                    };
                    if !repos.iter().any(|r| r["repo_id"].as_u64() == Some(rid)) {
                        return error(422, &format!("Unknown or inaccessible repository: {rid}"));
                    }
                    selected_ids.insert(rid);
                }
            } else if let Some(names) = by_names {
                for item in names {
                    let Some(name) = item.as_str() else {
                        return error(422, "Invalid full_name");
                    };
                    let Some(found) = repos.iter().find(|r| {
                        r["full_name"]
                            .as_str()
                            .is_some_and(|n| n.eq_ignore_ascii_case(name))
                    }) else {
                        return error(422, &format!("Unknown or inaccessible repository: {name}"));
                    };
                    selected_ids.insert(found["repo_id"].as_u64().unwrap());
                }
            }
            for repo in repos.iter_mut() {
                let rid = repo["repo_id"].as_u64().unwrap_or(0);
                repo["is_selected"] = json!(selected_ids.contains(&rid));
            }
            let mut selected_repos: Vec<Value> = repos
                .iter()
                .filter(|r| r["is_selected"].as_bool().unwrap_or(false))
                .cloned()
                .collect();
            selected_repos.sort_by(|a, b| {
                a["full_name"]
                    .as_str()
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .cmp(&b["full_name"].as_str().unwrap_or("").to_ascii_lowercase())
            });
            let selected_repo_ids: Vec<u64> = selected_repos
                .iter()
                .filter_map(|r| r["repo_id"].as_u64())
                .collect();
            let inst = state
                .github_installations
                .iter()
                .find(|i| i["installation_id"].as_u64() == Some(inst_id))
                .map(|i| github_enrich_inst(state, i))
                .unwrap();
            ok(json!({
                "installation": inst,
                "selected_repo_ids": selected_repo_ids,
                "selected_repos": selected_repos,
                "selected_count": selected_repos.len(),
            }))
        }
        _ => error(404, "Not Found"),
    }
}
