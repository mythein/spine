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
        }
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
        "is_lora": true,
        "lora_rank": 32,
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
        return signed(&segments[1..]);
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
            "name": KEY_NAME,
            "note": "Created for the mock server",
            "details": {
                "org_details": {"id": ORG_ID, "name": ORG_NAME},
                "user_details": {"id": USER_ID, "email": USER_EMAIL},
            },
        })),
        (Method::Delete, ["v1", "auth", "apikey", "me"]) => {
            state.revoked_keys.insert(VALID_KEY.to_string());
            no_content()
        }
        (Method::Get, ["v1", "auth", "whoami"]) => ok(json!({
            "email": USER_EMAIL,
            "user_id": USER_ID,
            "org_id": ORG_ID,
            "org_name": ORG_NAME,
        })),
        (Method::Get, ["v1", "billing", "balance"]) => ok(json!({
            "currency": "USD",
            "balance_micros": 125_500_000,
            "balance_usd": "125.50",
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
        _ => error(404, "Not Found"),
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
