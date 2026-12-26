//! End-to-end tests for Always-On `Project -> Experience` CLI commands,
//! 12-tool `spine mcp`, hidden legacy aliases, stateful `decide`, and zero-leak defense.

#![recursion_limit = "256"]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{json, Value};
use tiny_http::{Header, Response, Server};

const KEY: &str = "mock-key-persistent-0000";
const PROJECT_ID: &str = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
const EXPERIENCE_ID: &str = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
const CODE_NAME: &str = "M-v13-moonwalk-exp-midi-tr-3fa9c2";
const MODEL_CODE_NAME: &str = "M-v13-moonwalk-mod-midi-tr-8b01de";
const TASK_ID: &str = "11111111-1111-1111-1111-111111111111";
const RUN_ID: &str = "33333333-3333-3333-3333-333333333333";
const MODEL_ID: &str = "22222222-2222-2222-2222-222222222222";
const ER_MODEL_ID: &str = "55555555-5555-5555-5555-555555555555";
const DECISION_ID: &str = "44444444-4444-4444-4444-444444444444";

struct Recorded {
    method: String,
    url: String,
    body: Option<Value>,
}

struct StubState {
    project: Value,
    exp_stage: String,
    exp_serving_live: bool,
    exp_files: Vec<Value>,
    exp_updates: Vec<Value>,
    uploaded_blobs: Vec<(String, Vec<u8>)>,
    watch_calls: usize,
    usage_supported: bool,
}

struct StubServer {
    url: String,
    requests: Arc<Mutex<Vec<Recorded>>>,
    state: Arc<Mutex<StubState>>,
    #[allow(dead_code)]
    watch_policy: Arc<Mutex<Value>>,
}

impl StubServer {
    fn start() -> Self {
        let server = Server::http("127.0.0.1:0").expect("bind loopback");
        let addr = server.server_addr().to_ip().expect("ip addr");
        let base_url = format!("http://{addr}");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let watch_policy = Arc::new(Mutex::new(json!({
            "task_id": TASK_ID,
            "enabled": false,
            "on_push": true,
            "watch_branch": "main",
            "watch_paths": ["src/"],
            "on_outcomes": false,
            "min_outcomes": null,
            "on_schedule": false,
            "schedule_interval_minutes": null,
            "cooldown_minutes": 60,
            "max_gpu_hours": null,
            "last_triggered_at": null,
            "last_trained_commit_sha": null,
            "last_trained_outcome_at": null,
            "created_at": null,
            "updated_at": null
        })));
        let state = Arc::new(Mutex::new(StubState {
            project: json!({
                "project_id": PROJECT_ID,
                "slug": "logistics-ops",
                "name": "Logistics Ops",
                "summary": "Fleet dispatch and routing",
                "context": "Warehouse shifts end at 18:00 UTC.",
                "status": "active",
                "experience_count": 1,
                "live_count": 1,
                "created_at": "2026-12-18T08:00:00Z",
                "updated_at": "2026-12-18T08:00:00Z",
                // Injected secret/internal fields to prove zero-leak stripping:
                "memory": {"internal_notes": "do not expose"},
                "github_repo": "secret/org",
                "capabilities": {"runtime": "experience_runtime"}
            }),
            exp_stage: "ready".into(),
            exp_serving_live: true,
            exp_files: Vec::new(),
            exp_updates: vec![json!({
                "update_id": "upd-0001",
                "seq": 1,
                "kind": "brief",
                "message": "Minimize late deliveries.",
                "file_ids": [],
                "created_at": "2026-12-18T08:05:00Z"
            })],
            uploaded_blobs: Vec::new(),
            watch_calls: 0,
            usage_supported: true,
        }));

        let reqs_ref = Arc::clone(&requests);
        let state_ref = Arc::clone(&state);
        let watch_ref = Arc::clone(&watch_policy);
        let project_tag = Arc::new(Mutex::new(Value::Null));
        let project_tag_ref = Arc::clone(&project_tag);
        let server_base = base_url.clone();

        thread::spawn(move || {
            for mut req in server.incoming_requests() {
                let method = req.method().as_str().to_string();
                let url = req.url().to_string();
                let mut raw_bytes = Vec::new();
                let _ = req.as_reader().read_to_end(&mut raw_bytes);

                // Presigned storage PUT
                if method == "PUT" && url.starts_with("/_storage/") {
                    let fid = url.trim_start_matches("/_storage/").to_string();
                    state_ref
                        .lock()
                        .unwrap()
                        .uploaded_blobs
                        .push((fid, raw_bytes));
                    let resp = Response::from_string("").with_status_code(200);
                    let _ = req.respond(resp);
                    continue;
                }

                let raw = String::from_utf8_lossy(&raw_bytes).into_owned();
                let body = if raw.trim().is_empty() {
                    None
                } else {
                    serde_json::from_str::<Value>(&raw).ok()
                };
                reqs_ref.lock().unwrap().push(Recorded {
                    method: method.clone(),
                    url: url.clone(),
                    body: body.clone(),
                });

                let build_exp_status = |st: &StubState| {
                    let questions = if st.exp_stage == "needs_input" {
                        json!([
                            {"id": "q1", "question": "What is the maximum route duration?"},
                            {"id": "q2", "question": "Should we use experience_runtime grpo?"}
                        ])
                    } else {
                        json!([])
                    };
                    json!({
                        "experience_id": EXPERIENCE_ID,
                        "project_id": PROJECT_ID,
                        "project_slug": "logistics-ops",
                        "name": "Delivery routing",
                        "code_name": CODE_NAME,
                        "stage": st.exp_stage,
                        "progress_percent": if st.exp_stage == "training" { json!(45) } else { Value::Null },
                        "summary": match st.exp_stage.as_str() {
                            "ready" => "Ready and serving live decisions.",
                            "needs_input" => "Waiting on route duration constraint.",
                            "paused" => "Paused. Send resume to continue.",
                            "archived" => "Archived.",
                            "training" => "Learning in progress.",
                            _ => "Setting up your experience.",
                        },
                        "improvement": {
                            "verdict": "improved",
                            "headline": "Beats your current approach on new test cases.",
                            "confidence": "high"
                        },
                        "serving": {
                            "live": st.exp_serving_live,
                            "status": if st.exp_serving_live { "live" } else { "off" },
                            "supports_sessions": true,
                            "supports_feedback": true,
                            "supports_chat": true,
                            "decisions_count": 12,
                            "live_since": if st.exp_serving_live { json!("2026-12-18T08:30:00Z") } else { Value::Null },
                            "model_code_name": MODEL_CODE_NAME
                        },
                        "interface": {
                            "input_schema": {"type": "object", "properties": {"queue": {"type": "integer"}}},
                            "output_schema": {"type": "object", "properties": {"lane": {"type": "string"}}}
                        },
                        "questions": questions,
                        "budget": {"used_gpu_hours": 0.4, "cap_gpu_hours": 10.0, "cap_reached": false},
                        "pending_updates": 0,
                        "auto_serve": true,
                        "auto_resume_on_update": true,
                        "idle_sleep_hours": 24,
                        "recent_activity": [
                            {"at": "2026-12-18T08:20:00Z", "actor": "agent", "kind": "milestone", "text": "Evaluated on new test cases."},
                            {"at": "2026-12-18T08:21:00Z", "actor": "system", "kind": "debug", "text": "Loaded /tmp/lanes.so on experience_runtime"}
                        ],
                        "files_count": st.exp_files.len(),
                        "started_at": "2026-12-18T08:06:00Z",
                        "created_at": "2026-12-18T08:05:00Z",
                        "updated_at": "2026-12-18T08:30:00Z",
                        "training": {
                            "round": 4,
                            "total_rounds": 8,
                            "step": 36,
                            "total_steps": 64,
                            "elapsed_seconds": 220.0,
                            "eta_seconds": 168.0,
                            "actors": 64,
                            "rollouts": 12480,
                            "simulations": 54000,
                            "episodes_per_sec": 252.0,
                            "secret_lr": 0.0003,
                            "best": {"round": 4, "step": 36, "score": -844.0, "difference": 68.0},
                            "checkpoints": [
                                {"name": "round-004", "round": 4, "step": 36, "score": -844.0, "difference": 68.0, "best": true}
                            ],
                            "events": [
                                {"elapsed_seconds": 52.0, "kind": "eval", "message": "Eval round 1: -916.5 (-4.5 vs current) - best"},
                                {"elapsed_seconds": 60.0, "kind": "debug", "message": "Adjusted lr=3e-4 with grpo"}
                            ],
                            "learned": [
                                "Grouping nearby stops reduced late deliveries.",
                                "Used lr=1e-4 on experience_runtime."
                            ]
                        },
                        // Injected forbidden fields to verify zero-leak stripping:
                        "capabilities": {"runtime": "experience_runtime", "encoder": "entity_transformer"},
                        "resolved_capabilities": {"runtime": "experience_runtime"},
                        "bundle_version": 1,
                        "project_memory": "internal-secret"
                    })
                };

                let build_exp_summary = |st: &StubState| {
                    json!({
                        "experience_id": EXPERIENCE_ID,
                        "project_id": PROJECT_ID,
                        "project_slug": "logistics-ops",
                        "name": "Delivery routing",
                        "code_name": CODE_NAME,
                        "stage": st.exp_stage,
                        "progress_percent": if st.exp_stage == "training" { json!(45) } else { Value::Null },
                        "summary": "Ready and serving live decisions.",
                        "served": st.exp_serving_live,
                        "needs_input": st.exp_stage == "needs_input",
                        "auto_serve": true,
                        "pending_updates": 0,
                        "created_at": "2026-12-18T08:05:00Z",
                        "updated_at": "2026-12-18T08:30:00Z",
                        "capabilities": {"runtime": "experience_runtime"}
                    })
                };

                let (status, payload): (u16, Value) = match (method.as_str(), url.as_str()) {
                    // ----------------- Projects -----------------
                    ("GET", p) if p == "/v1/projects" || p.starts_with("/v1/projects?") => {
                        let st = state_ref.lock().unwrap();
                        (200, json!({"projects": [st.project.clone()]}))
                    }
                    ("POST", "/v1/projects") => {
                        let mut st = state_ref.lock().unwrap();
                        if let Some(b) = &body {
                            if let Some(n) = b.get("name") {
                                st.project["name"] = n.clone();
                            }
                            if let Some(s) = b.get("summary") {
                                st.project["summary"] = s.clone();
                            }
                            if let Some(c) = b.get("context") {
                                st.project["context"] = c.clone();
                            }
                            if let Some(slug) = b.get("slug") {
                                st.project["slug"] = slug.clone();
                            }
                        }
                        let mut detail = st.project.clone();
                        detail["experiences"] = json!([]);
                        (201, detail)
                    }
                    ("GET", p)
                        if p.starts_with(&format!("/v1/projects/{PROJECT_ID}"))
                            || p.starts_with("/v1/projects/logistics-ops") =>
                    {
                        let st = state_ref.lock().unwrap();
                        let mut detail = st.project.clone();
                        detail["experiences"] = json!([{
                            "experience_id": EXPERIENCE_ID,
                            "name": "Delivery routing",
                            "code_name": CODE_NAME,
                            "stage": st.exp_stage,
                            "summary": "Ready and serving live decisions.",
                            "served": st.exp_serving_live,
                            "needs_input": st.exp_stage == "needs_input",
                            "updated_at": "2026-12-18T08:30:00Z"
                        }]);
                        (200, detail)
                    }
                    ("PATCH", p)
                        if p == format!("/v1/projects/{PROJECT_ID}")
                            || p == "/v1/projects/logistics-ops" =>
                    {
                        let mut st = state_ref.lock().unwrap();
                        if let Some(b) = &body {
                            for key in ["name", "summary", "context", "status"] {
                                if let Some(val) = b.get(key) {
                                    st.project[key] = val.clone();
                                }
                            }
                        }
                        let mut detail = st.project.clone();
                        detail["experiences"] = json!([]);
                        (200, detail)
                    }

                    // ----------------- Experiences -----------------
                    ("GET", p) if p == "/v1/experiences" || p.starts_with("/v1/experiences?") => {
                        let st = state_ref.lock().unwrap();
                        (200, json!({"experiences": [build_exp_summary(&st)]}))
                    }
                    ("POST", "/v1/experiences") => {
                        let mut st = state_ref.lock().unwrap();
                        let start = body
                            .as_ref()
                            .and_then(|b| b.get("start"))
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        st.exp_stage = if start {
                            "setting_up".into()
                        } else {
                            "idle".into()
                        };
                        (201, build_exp_status(&st))
                    }
                    ("GET", p)
                        if p == format!("/v1/experiences/{EXPERIENCE_ID}")
                            || p == format!("/v1/experiences/{EXPERIENCE_ID}/status") =>
                    {
                        let mut st = state_ref.lock().unwrap();
                        if st.exp_stage == "training" {
                            st.watch_calls += 1;
                            if st.watch_calls >= 2 {
                                st.exp_stage = "ready".into();
                                st.exp_serving_live = true;
                            }
                        }
                        (200, build_exp_status(&st))
                    }
                    ("GET", p)
                        if p.starts_with(&format!("/v1/experiences/{EXPERIENCE_ID}/updates")) =>
                    {
                        let st = state_ref.lock().unwrap();
                        (200, json!({"updates": st.exp_updates}))
                    }
                    ("POST", p) if p == format!("/v1/experiences/{EXPERIENCE_ID}/updates") => {
                        let mut st = state_ref.lock().unwrap();
                        let kind = body
                            .as_ref()
                            .and_then(|b| b.get("kind"))
                            .and_then(Value::as_str)
                            .unwrap_or("progress")
                            .to_string();
                        let msg = body
                            .as_ref()
                            .and_then(|b| b.get("message"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let fids = body
                            .as_ref()
                            .and_then(|b| b.get("file_ids"))
                            .cloned()
                            .unwrap_or_else(|| json!([]));
                        let seq = st.exp_updates.len() as u64 + 1;
                        let uid = format!("upd-{seq:04}");
                        st.exp_updates.push(json!({
                            "update_id": uid,
                            "seq": seq,
                            "kind": kind,
                            "message": msg,
                            "file_ids": fids,
                            "created_at": "2026-12-18T08:40:00Z"
                        }));
                        st.exp_stage = "updating".into();
                        (
                            201,
                            json!({
                                "experience_id": EXPERIENCE_ID,
                                "update_id": uid,
                                "update_seq": seq,
                                "kind": kind,
                                "stage": "updating",
                                "summary": "Reviewing your latest updates.",
                                "resume_action": "queued_for_next_round",
                                "files_uploaded": [],
                                "created_at": "2026-12-18T08:40:00Z"
                            }),
                        )
                    }
                    ("GET", p) if p == format!("/v1/experiences/{EXPERIENCE_ID}/files") => {
                        let st = state_ref.lock().unwrap();
                        (200, json!({"files": st.exp_files}))
                    }
                    ("POST", p) if p == format!("/v1/experiences/{EXPERIENCE_ID}/files") => {
                        let mut st = state_ref.lock().unwrap();
                        let idx = st.exp_files.len() + 1;
                        let fid = format!("file-{idx:04}");
                        let name = body
                            .as_ref()
                            .and_then(|b| b.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("upload.csv")
                            .to_string();
                        let kind = body
                            .as_ref()
                            .and_then(|b| b.get("kind"))
                            .and_then(Value::as_str)
                            .unwrap_or("data")
                            .to_string();
                        let size_bytes = body
                            .as_ref()
                            .and_then(|b| b.get("size_bytes"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        let ct = body
                            .as_ref()
                            .and_then(|b| b.get("content_type"))
                            .and_then(Value::as_str)
                            .unwrap_or("application/octet-stream")
                            .to_string();
                        let record = json!({
                            "file_id": fid,
                            "name": name,
                            "kind": kind,
                            "size_bytes": size_bytes,
                            "content_type": ct,
                            "status": "pending",
                            "created_at": "2026-12-18T08:10:00Z"
                        });
                        st.exp_files.push(record.clone());
                        (
                            201,
                            json!({
                                "file": record,
                                "upload": {
                                    "method": "PUT",
                                    "url": format!("{server_base}/_storage/{fid}"),
                                    "headers": {
                                        "Content-Type": ct,
                                        "Content-Length": size_bytes.to_string()
                                    }
                                }
                            }),
                        )
                    }
                    ("GET", p) if p == "/v1/usage/tokens" || p.starts_with("/v1/usage/tokens?") => {
                        let st = state_ref.lock().unwrap();
                        if !st.usage_supported {
                            (404, json!({"detail": "Not Found"}))
                        } else {
                            let query = url.split_once('?').map(|(_, q)| q).unwrap_or("");
                            let days = query
                                .split('&')
                                .find_map(|pair| pair.strip_prefix("days="))
                                .and_then(|v| v.parse::<u64>().ok())
                                .unwrap_or(14);
                            (
                                200,
                                json!({
                                    "organization_id": "org-1",
                                    "window_days": days,
                                    "totals": {
                                        "all_time_tokens": 1248500,
                                        "today_tokens": 84200,
                                        "week_tokens": 412900,
                                        "serving_tokens": 318400,
                                        "serving_today_tokens": 24600,
                                        "serving_week_tokens": 148200,
                                        "training_tokens": 930100,
                                        "training_today_tokens": 59600,
                                        "training_week_tokens": 264700,
                                        "serving_requests_all_time": 2340,
                                        "serving_requests_today": 142,
                                        "serving_requests_week": 890
                                    },
                                    "daily": [
                                        {
                                            "date": "2026-12-17",
                                            "total_tokens": 41200,
                                            "prompt_tokens": 28400,
                                            "completion_tokens": 12800,
                                            "serving_tokens": 11500,
                                            "training_tokens": 29700,
                                            "serving_requests": 64
                                        },
                                        {
                                            "date": "2026-12-18",
                                            "total_tokens": 84200,
                                            "prompt_tokens": 52000,
                                            "completion_tokens": 32200,
                                            "serving_tokens": 24600,
                                            "training_tokens": 59600,
                                            "serving_requests": 142
                                        }
                                    ],
                                    "by_experience": [
                                        {
                                            "experience_id": EXPERIENCE_ID,
                                            "experience_name": "Delivery routing",
                                            "served": true,
                                            "updated_at": "2026-12-18T20:16:21Z",
                                            "total_tokens": 182400,
                                            "serving_tokens": 64200,
                                            "serving_requests": 412,
                                            "last_used_at": "2026-12-18T20:16:21Z"
                                        }
                                    ]
                                }),
                            )
                        }
                    }
                    ("POST", p)
                        if p.starts_with(&format!("/v1/experiences/{EXPERIENCE_ID}/files/"))
                            && p.ends_with("/complete") =>
                    {
                        let fid = p
                            .trim_start_matches(&format!("/v1/experiences/{EXPERIENCE_ID}/files/"))
                            .trim_end_matches("/complete");
                        let mut st = state_ref.lock().unwrap();
                        let mut found = json!({"file_id": fid, "status": "ready"});
                        for item in &mut st.exp_files {
                            if item.get("file_id").and_then(Value::as_str) == Some(fid) {
                                item["status"] = json!("ready");
                                found = item.clone();
                                break;
                            }
                        }
                        (200, found)
                    }
                    ("DELETE", p)
                        if p.starts_with(&format!("/v1/experiences/{EXPERIENCE_ID}/files/")) =>
                    {
                        let fid = p
                            .trim_start_matches(&format!("/v1/experiences/{EXPERIENCE_ID}/files/"));
                        let mut st = state_ref.lock().unwrap();
                        st.exp_files
                            .retain(|f| f.get("file_id").and_then(Value::as_str) != Some(fid));
                        (204, json!({}))
                    }
                    ("POST", p) if p == format!("/v1/experiences/{EXPERIENCE_ID}/state") => {
                        let mut st = state_ref.lock().unwrap();
                        if let Some(action) = body
                            .as_ref()
                            .and_then(|b| b.get("action"))
                            .and_then(Value::as_str)
                        {
                            match action {
                                "pause" => st.exp_stage = "paused".into(),
                                "resume" => st.exp_stage = "training".into(),
                                "archive" => {
                                    st.exp_stage = "archived".into();
                                    st.exp_serving_live = false;
                                }
                                "unarchive" => st.exp_stage = "ready".into(),
                                "serve" => {
                                    st.exp_stage = "ready".into();
                                    st.exp_serving_live = true;
                                }
                                "stop_serving" => st.exp_serving_live = false,
                                _ => {}
                            }
                        }
                        (200, build_exp_status(&st))
                    }
                    ("POST", p) if p == format!("/v1/experiences/{EXPERIENCE_ID}/decide") => (
                        200,
                        json!({
                            "experience_id": EXPERIENCE_ID,
                            "decision_id": DECISION_ID,
                            "action": {"lane": "express"},
                            "confidence": 0.91,
                            "alternatives": [{"action": {"lane": "express"}, "probability": 0.91}],
                            "value": 1.35,
                            "latency_ms": 6.2,
                            "agrees_with_taken": body.as_ref().and_then(|b| b.get("taken")).map(|_| true),
                            // Forbidden internal field that MUST be stripped:
                            "search_stats": {"simulations": 64, "depth": 8, "backend": "cpu"}
                        }),
                    ),
                    ("POST", p) if p == format!("/v1/experiences/{EXPERIENCE_ID}/ask") => (
                        200,
                        json!({
                            "experience_id": EXPERIENCE_ID,
                            "answer": "Use the express lane when queue exceeds 4.",
                            "decision": {
                                "experience_id": EXPERIENCE_ID,
                                "decision_id": DECISION_ID,
                                "action": {"lane": "express"},
                                "confidence": 0.91,
                                "search_stats": {"simulations": 32}
                            }
                        }),
                    ),

                    // ----------------- Hidden legacy routes (Decision 3A) -----------------
                    ("GET", p) if p == "/v1/tasks" || p.starts_with("/v1/tasks?") => {
                        let current_project = project_tag_ref.lock().unwrap().clone();
                        let query_project = p
                            .split_once("?project=")
                            .map(|(_, q)| q.replace("%2F", "/").replace("%2f", "/"));
                        let include = match query_project {
                            None => true,
                            Some(ref wanted) => current_project.as_str() == Some(wanted.as_str()),
                        };
                        let tasks = if include {
                            json!([{
                                "id": TASK_ID,
                                "name": "Order dispatch",
                                "goal": "Minimize late deliveries",
                                "project": current_project,
                                "capabilities": {"runtime": "experience_runtime"},
                                "champion_model_id": MODEL_ID,
                                "file_count": 0,
                                "total_bytes": 0,
                                "created_via": "api_key",
                                "created_by": "ada@example.com",
                                "created_at": "2026-12-17T10:00:00Z",
                                "updated_at": "2026-12-17T10:00:00Z"
                            }])
                        } else {
                            json!([])
                        };
                        (200, json!({ "tasks": tasks }))
                    }
                    ("POST", "/v1/tasks") => {
                        if let Some(proj) = body.as_ref().and_then(|b| b.get("project")) {
                            *project_tag_ref.lock().unwrap() = proj.clone();
                        }
                        (
                            201,
                            json!({
                                "id": TASK_ID,
                                "name": "Order dispatch",
                                "goal": "Minimize late deliveries",
                                "project": project_tag_ref.lock().unwrap().clone(),
                                "capabilities": {"runtime": "experience_runtime"},
                                "champion_model_id": null,
                                "file_count": 0,
                                "total_bytes": 0,
                                "created_via": "api_key",
                                "created_by": "ada@example.com",
                                "created_at": "2026-12-17T10:00:00Z",
                                "updated_at": "2026-12-17T10:00:00Z",
                                "files": []
                            }),
                        )
                    }
                    ("GET", p) if p == format!("/v1/tasks/{TASK_ID}") => (
                        200,
                        json!({
                            "id": TASK_ID,
                            "name": "Order dispatch",
                            "goal": "Minimize late deliveries",
                            "project": project_tag_ref.lock().unwrap().clone(),
                            "capabilities": {"runtime": "experience_runtime"},
                            "champion_model_id": MODEL_ID,
                            "file_count": 0,
                            "total_bytes": 0,
                            "created_via": "api_key",
                            "created_by": "ada@example.com",
                            "created_at": "2026-12-17T10:00:00Z",
                            "updated_at": "2026-12-17T10:00:00Z",
                            "files": []
                        }),
                    ),
                    ("GET", p) if p == format!("/v1/tasks/{TASK_ID}/watch") => {
                        (200, watch_ref.lock().unwrap().clone())
                    }
                    ("PUT", p) if p == format!("/v1/tasks/{TASK_ID}/watch") => {
                        let mut wp = watch_ref.lock().unwrap();
                        if let Some(obj) = body.as_ref().and_then(Value::as_object) {
                            for (k, v) in obj {
                                wp[k] = v.clone();
                            }
                        }
                        (200, wp.clone())
                    }
                    ("POST", p) if p == format!("/v1/tasks/{TASK_ID}/evolve") => (
                        201,
                        json!({
                            "id": RUN_ID,
                            "task_id": TASK_ID,
                            "task_name": "Order dispatch",
                            "status": "queued",
                            "stage": "queued",
                            "progress": 0,
                            "max_gpu_hours": 1.5,
                            "profile": "fast",
                            "trigger": "evolve",
                            "trigger_note": body.as_ref().and_then(|b| b.get("note")).cloned().unwrap_or(Value::Null),
                            "capabilities": {"runtime": "experience_runtime"},
                            "resolved_capabilities": {"runtime": "experience_runtime"},
                            "created_via": "api_key",
                            "created_by": "ada@example.com",
                            "created_at": "2026-12-17T10:05:00Z",
                            "updated_at": "2026-12-17T10:05:00Z"
                        }),
                    ),
                    ("GET", p) if p == format!("/v1/models/{ER_MODEL_ID}") => (
                        200,
                        json!({
                            "id": ER_MODEL_ID,
                            "name": "Adaptive controller",
                            "task_name": "Order dispatch",
                            "run_id": RUN_ID,
                            "size_bytes": 4096,
                            "bundle_version": 1,
                            "capabilities": {"runtime": "experience_runtime"},
                            "training": {"seconds": 30.0},
                            "evaluation": {"verdict": "better"},
                            "serving": {
                                "status": "on",
                                "decisions": 5,
                                "chat": false,
                                "latency_tier": "standard",
                                "stateful": true
                            },
                            "created_by": "ada@example.com",
                            "created_at": "2026-12-17T10:15:00Z"
                        }),
                    ),
                    ("POST", p) if p == format!("/v1/models/{ER_MODEL_ID}/serve") => {
                        if body
                            .as_ref()
                            .and_then(|b| b.get("latency_tier"))
                            .and_then(Value::as_str)
                            == Some("low-latency")
                        {
                            (
                                422,
                                json!({
                                    "detail": "This model currently supports the standard latency tier only."
                                }),
                            )
                        } else {
                            (
                                200,
                                json!({
                                    "id": ER_MODEL_ID,
                                    "name": "Adaptive controller",
                                    "serving": {"status": "starting", "latency_tier": "standard", "stateful": true}
                                }),
                            )
                        }
                    }
                    ("POST", p)
                        if p == format!("/v1/models/{MODEL_ID}/decide")
                            || p == format!("/v1/models/{ER_MODEL_ID}/decide") =>
                    {
                        (
                            200,
                            json!({
                                "model": MODEL_ID,
                                "decision_id": DECISION_ID,
                                "action": {"route": "express"},
                                "confidence": 0.87,
                                "alternatives": [{"action": {"route": "express"}, "probability": 0.87}],
                                "policy_top": [{"action": {"route": "express"}, "probability": 0.87}],
                                "value": 1.42,
                                "latency_ms": 9.5
                            }),
                        )
                    }
                    ("POST", "/v1/chat/completions") => (
                        200,
                        json!({
                            "id": "chatcmpl-test",
                            "object": "chat.completion",
                            "created": 1734430000,
                            "model": MODEL_ID,
                            "choices": [{
                                "index": 0,
                                "finish_reason": "stop",
                                "message": {
                                    "role": "assistant",
                                    "content": "Dispatch via express lane."
                                }
                            }],
                            "decision": {
                                "decision_id": DECISION_ID,
                                "action": {"route": "express"},
                                "confidence": 0.87
                            }
                        }),
                    ),
                    ("POST", p) if p == format!("/v1/models/{MODEL_ID}/promote") => (
                        200,
                        json!({
                            "model_id": MODEL_ID,
                            "task_id": TASK_ID,
                            "champion_model_id": MODEL_ID
                        }),
                    ),
                    ("POST", "/v1/outcomes") => (
                        201,
                        json!({
                            "decision_id": DECISION_ID,
                            "reward": 1.25
                        }),
                    ),
                    _ => (404, json!({"detail": "Not found."})),
                };

                let header =
                    Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap();
                let resp = Response::from_string(payload.to_string())
                    .with_status_code(status)
                    .with_header(header);
                let _ = req.respond(resp);
            }
        });

        Self {
            url: base_url,
            requests,
            state,
            watch_policy,
        }
    }
}

fn run_spine_in(cwd: &Path, base_url: &str, args: &[&str], stdin: &str) -> (i32, String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_spine"));
    cmd.args(args)
        .current_dir(cwd)
        .env_clear()
        .env("HOME", cwd)
        .env("SPINE_BASE_URL", base_url)
        .env("SPINE_API_KEY", KEY)
        .env("SPINE_ACCEPT_TERMS", "2026-12-19")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn spine");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn run_spine(base_url: &str, args: &[&str], stdin: &str) -> (i32, String, String) {
    let home = tempfile::tempdir().unwrap();
    run_spine_in(home.path(), base_url, args, stdin)
}

#[test]
fn top_level_help_shows_always_on_surface_and_hides_legacy_and_removed_commands() {
    let stub = StubServer::start();
    let (code, stdout, stderr) = run_spine(&stub.url, &["--help"], "");
    assert_eq!(code, 0, "stderr: {stderr}");

    for visible in [
        "project",
        "experience",
        "decide",
        "ask",
        "outcome",
        "auth",
        "billing",
        "mcp",
        "version",
    ] {
        assert!(stdout.contains(visible), "missing {visible} in:\n{stdout}");
    }

    // Legacy aliases are hidden from --help, and removed commands do not appear anywhere.
    for hidden_or_removed in [
        "  task ",
        "  run ",
        "  model ",
        "github",
        "session",
        "checkpoint",
    ] {
        assert!(
            !stdout.contains(hidden_or_removed),
            "unexpected {hidden_or_removed:?} in:\n{stdout}"
        );
    }

    // Removed commands/subcommands are rejected by CLI parser.
    for removed in [
        vec!["github", "status"],
        vec!["session", "export-trace", "s1"],
        vec!["billing", "checkpoint-storage"],
        vec!["checkpoint", "list"],
        vec!["task", "worlds"],
        vec!["task", "create", "--goal", "g", "--world", "city"],
        vec!["task", "create", "--goal", "g", "--repo", "org/app"],
        vec!["task", "watch", TASK_ID, "--on-push", "true"],
        vec!["model", "pr", MODEL_ID],
        vec!["experience", "pr", EXPERIENCE_ID],
        vec![
            "task",
            "create",
            "--goal",
            "g",
            "--runtime",
            "experience_runtime",
        ],
    ] {
        let (code, _, _) = run_spine(&stub.url, &removed, "");
        assert_ne!(code, 0, "expected {removed:?} to be rejected");
    }
}

#[test]
fn always_on_project_and_experience_cli_work_end_to_end_with_zero_leak() {
    let stub = StubServer::start();
    let ws = tempfile::tempdir().unwrap();
    let data_file = ws.path().join("routes.csv");
    std::fs::write(&data_file, "route_id,delay_min\n1,4\n2,1\n").unwrap();
    let ctx_file = ws.path().join("rules.md");
    std::fs::write(&ctx_file, "# Rules\nNo deliveries after 18:00 UTC.\n").unwrap();

    // 1. Project create, list, use (.spine-project), info, update
    let (code, stdout, stderr) = run_spine_in(
        ws.path(),
        &stub.url,
        &[
            "project",
            "create",
            "Logistics Ops",
            "--summary",
            "Fleet dispatch",
            "--context",
            "Warehouse shifts end at 18:00 UTC.",
            "--json",
        ],
        "",
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let created_proj: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(created_proj["project_id"], PROJECT_ID);
    assert!(created_proj.get("memory").is_none());
    assert!(created_proj.get("github_repo").is_none());
    assert!(created_proj.get("capabilities").is_none());

    let (code, stdout, stderr) = run_spine_in(
        ws.path(),
        &stub.url,
        &["project", "use", "logistics-ops"],
        "",
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(stdout.contains("logistics-ops"), "{stdout}");
    assert!(ws.path().join(".spine-project").is_file());

    // Project info picks up .spine-project automatically when omitted
    let (code, stdout, stderr) =
        run_spine_in(ws.path(), &stub.url, &["project", "info", "--json"], "");
    assert_eq!(code, 0, "stderr: {stderr}");
    let proj_info: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(proj_info["slug"], "logistics-ops");
    assert_eq!(proj_info["experiences"][0]["code_name"], CODE_NAME);
    assert!(!stdout.contains("experience_runtime"));
    assert!(!stdout.contains("github_repo"));

    let (code, stdout, stderr) = run_spine_in(
        ws.path(),
        &stub.url,
        &[
            "project",
            "update",
            PROJECT_ID,
            "--summary",
            "Updated fleet ops",
            "--json",
        ],
        "",
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let upd_proj: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(upd_proj["summary"], "Updated fleet ops");

    // 2. Experience create with local --file + --context-file (uses .spine-project, defers start -> uploads -> resumes)
    let data_arg = data_file.to_string_lossy().into_owned();
    let ctx_arg = ctx_file.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_spine_in(
        ws.path(),
        &stub.url,
        &[
            "experience",
            "create",
            "Delivery routing",
            "--brief",
            "Minimize late deliveries across city zones.",
            "--file",
            &data_arg,
            "--context-file",
            &ctx_arg,
            "--json",
        ],
        "",
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let exp_created: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(exp_created["experience_id"], EXPERIENCE_ID);
    assert_eq!(exp_created["stage"], "training");
    for forbidden in [
        "experience_runtime",
        "entity_transformer",
        "bundle_version",
        "project_memory",
        "capabilities",
        "lanes.so",
    ] {
        assert!(!stdout.contains(forbidden), "leaked {forbidden}:\n{stdout}");
    }

    // Confirm deferred-start -> upload -> complete -> resume order
    {
        let reqs = stub.requests.lock().unwrap();
        let create_req = reqs
            .iter()
            .find(|r| r.method == "POST" && r.url == "/v1/experiences")
            .unwrap();
        assert_eq!(create_req.body.as_ref().unwrap()["start"], json!(false));
        assert!(reqs.iter().any(
            |r| r.method == "POST" && r.url == format!("/v1/experiences/{EXPERIENCE_ID}/state")
        ));
        assert_eq!(stub.state.lock().unwrap().uploaded_blobs.len(), 2);
    }

    // 3. Experience status --watch settles from training -> ready
    let (code, stdout, stderr) = run_spine_in(
        ws.path(),
        &stub.url,
        &[
            "experience",
            "status",
            EXPERIENCE_ID,
            "--watch",
            "--interval",
            "1",
            "--json",
        ],
        "",
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let watched: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(watched["stage"], "ready");
    assert_eq!(watched["code_name"], CODE_NAME);
    assert_eq!(watched["name"], "Delivery routing");
    assert_eq!(watched["serving"]["live"], true);
    assert_eq!(watched["serving"]["model_code_name"], MODEL_CODE_NAME);
    assert_eq!(watched["started_at"], "2026-12-18T08:06:00Z");
    assert_eq!(watched["training"]["actors"], 64);
    assert_eq!(watched["training"]["rollouts"], 12480);
    assert_eq!(watched["training"]["simulations"], 54000);
    assert_eq!(watched["training"]["events"].as_array().unwrap().len(), 1);
    assert_eq!(watched["training"]["learned"].as_array().unwrap().len(), 1);
    assert!(!stdout.contains("secret_lr"), "leaked secret_lr:\n{stdout}");
    assert!(!stdout.contains("lr=3e-4"), "leaked lr:\n{stdout}");

    // Human-readable `exp status` prints Learning & Learned without leaks.
    let (code, table_out, stderr) =
        run_spine_in(ws.path(), &stub.url, &["exp", "status", EXPERIENCE_ID], "");
    assert_eq!(code, 0, "stderr: {stderr}");
    for want in [
        "Code name",
        CODE_NAME,
        "Live model",
        MODEL_CODE_NAME,
        "Learning",
        "4 / 8",
        "36 / 64",
        "Streams",
        "Trials",
        "Answers",
        "Speed",
        "12.5k",
        "54.0k",
        "252 trials/s",
        "-844.0 (+68.0 vs current)",
        "Learned:",
        "Grouping nearby stops reduced late deliveries.",
    ] {
        assert!(table_out.contains(want), "missing {want:?}:\n{table_out}");
    }
    for old_jargon in [
        "Actors",
        "Rollouts",
        "Simulations",
        "Throughput",
        "ep/s",
        "vs base",
    ] {
        assert!(
            !table_out.contains(old_jargon),
            "old jargon {old_jargon:?} leaked in CLI output:\n{table_out}"
        );
    }
    assert!(!table_out.contains("lr=1e-4"), "{table_out}");

    // The experience list shows each experience's code name beside its own name.
    let (code, list_out, stderr) = run_spine_in(ws.path(), &stub.url, &["exp", "list"], "");
    assert_eq!(code, 0, "stderr: {stderr}");
    for want in ["Code name", "Delivery routing", CODE_NAME] {
        assert!(list_out.contains(want), "missing {want:?}:\n{list_out}");
    }
    let (code, list_json, stderr) =
        run_spine_in(ws.path(), &stub.url, &["exp", "list", "--json"], "");
    assert_eq!(code, 0, "stderr: {stderr}");
    let listed: Value = serde_json::from_str(&list_json).unwrap();
    assert_eq!(listed["experiences"][0]["code_name"], CODE_NAME);

    // 4. Experience needs_input sanitizes clarifying questions (drops forbidden terms)
    stub.state.lock().unwrap().exp_stage = "needs_input".into();
    let (code, stdout, stderr) = run_spine_in(
        ws.path(),
        &stub.url,
        &["exp", "status", EXPERIENCE_ID, "--json"],
        "",
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let needs_in: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(needs_in["questions"].as_array().unwrap().len(), 1);
    assert_eq!(
        needs_in["questions"][0]["question"],
        "What is the maximum route duration?"
    );
    assert!(!stdout.contains("grpo"));

    // 5. Experience update with --kind answer and --file, then history, files, pause/resume/serve/stop-serving
    let (code, stdout, stderr) = run_spine_in(
        ws.path(),
        &stub.url,
        &[
            "experience",
            "update",
            EXPERIENCE_ID,
            "Max route duration is 4 hours.",
            "--kind",
            "answer",
            "--file",
            &data_arg,
            "--json",
        ],
        "",
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let upd_out: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(upd_out["kind"], "answer");

    let (code, stdout, stderr) = run_spine_in(
        ws.path(),
        &stub.url,
        &["experience", "history", EXPERIENCE_ID, "--json"],
        "",
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let hist: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(hist["updates"].as_array().unwrap().len(), 2);

    let (code, stdout, stderr) = run_spine_in(
        ws.path(),
        &stub.url,
        &["experience", "files", EXPERIENCE_ID, "--json"],
        "",
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let files_out: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(files_out["files"].as_array().unwrap().len(), 3);

    for (cmd, expected_stage) in [
        ("pause", "paused"),
        ("resume", "training"),
        ("serve", "ready"),
        ("archive", "archived"),
        ("unarchive", "ready"),
    ] {
        let (code, stdout, stderr) = run_spine_in(
            ws.path(),
            &stub.url,
            &["experience", cmd, EXPERIENCE_ID, "--json"],
            "",
        );
        assert_eq!(code, 0, "cmd={cmd} stderr: {stderr}");
        let st: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(st["stage"], expected_stage, "cmd={cmd}");
    }

    // 6. Top-level decide (experience stateful), ask (experience), outcome, and 404 fallback to legacy model
    let (code, stdout, stderr) = run_spine_in(
        ws.path(),
        &stub.url,
        &[
            "decide",
            EXPERIENCE_ID,
            "--state",
            r#"{"queue":5}"#,
            "--session-id",
            "sess-1",
            "--reset-session",
            "--feedback",
            r#"{"prev_reward":1.5,"trial_idx":1,"trial_tick":4}"#,
            "--json",
        ],
        "",
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let dec: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(dec["decision_id"], DECISION_ID);
    assert_eq!(dec["action"]["lane"], "express");
    assert!(dec.get("search_stats").is_none());

    let (code, stdout, stderr) = run_spine_in(
        ws.path(),
        &stub.url,
        &["ask", EXPERIENCE_ID, "Which lane should I pick?", "--json"],
        "",
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let asked: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        asked["answer"],
        "Use the express lane when queue exceeds 4."
    );
    assert!(!stdout.contains("search_stats"));

    // 404 fallback on top-level decide & ask reaches legacy model routes cleanly
    let (code, stdout, stderr) = run_spine_in(
        ws.path(),
        &stub.url,
        &["decide", MODEL_ID, "--state", r#"{"queue":2}"#, "--json"],
        "",
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let legacy_dec: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(legacy_dec["action"]["route"], "express");

    let (code, stdout, stderr) = run_spine_in(
        ws.path(),
        &stub.url,
        &["ask", MODEL_ID, "Which lane?", "--json"],
        "",
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(stdout.contains("Dispatch via express lane."));

    let (code, stdout, stderr) = run_spine_in(
        ws.path(),
        &stub.url,
        &["outcome", DECISION_ID, "--reward", "1.25", "--json"],
        "",
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let out_val: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(out_val["decision_id"], DECISION_ID);
}

#[test]
fn legacy_task_run_model_top_level_commands_are_removed_and_stateful_decide_works() {
    let stub = StubServer::start();

    for removed in [
        vec!["task", "list"],
        vec!["run", "list"],
        vec!["model", "list"],
        vec!["model", "info", ER_MODEL_ID],
    ] {
        let (code, _, _) = run_spine(&stub.url, &removed, "");
        assert_ne!(
            code, 0,
            "expected legacy command {removed:?} to be rejected"
        );
    }

    // Top-level stateful decide still works cleanly.
    let (code, stdout, stderr) = run_spine(
        &stub.url,
        &[
            "decide",
            ER_MODEL_ID,
            "--state",
            r#"{"pos":[1,2]}"#,
            "--session-id",
            "ep-1",
            "--reset-session",
            "--json",
        ],
        "",
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(stdout.contains(DECISION_ID));
}

#[test]
fn mcp_exposes_strictly_12_core_tools_with_safe_uploads_and_zero_leak() {
    let stub = StubServer::start();
    let ws = tempfile::tempdir().unwrap();
    let safe_csv = ws.path().join("orders.csv");
    std::fs::write(&safe_csv, "id,zone\n1,north\n").unwrap();
    let secret_env = ws.path().join(".env");
    std::fs::write(&secret_env, "API_KEY=do_not_upload\n").unwrap();
    let access_dir = ws.path().join("ACCESS");
    std::fs::create_dir_all(&access_dir).unwrap();
    let secret_access = access_dir.join("tokens.txt");
    std::fs::write(&secret_access, "secret\n").unwrap();

    let mcp_input = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}).to_string(),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string(),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}).to_string(),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"create_project","arguments":{"name":"Logistics Ops","summary":"Fleet dispatch"}}}).to_string(),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_projects","arguments":{}}}).to_string(),
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"get_project","arguments":{"project_id":PROJECT_ID}}}).to_string(),
        json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"update_project","arguments":{"project_id":PROJECT_ID,"summary":"Updated"}}}).to_string(),
        json!({
            "jsonrpc":"2.0","id":7,"method":"tools/call",
            "params":{
                "name":"create_experience",
                "arguments":{
                    "project_id":PROJECT_ID,
                    "brief":"Minimize late deliveries.",
                    "files":[{"path": safe_csv.to_string_lossy(), "kind": "data"}],
                    "inline_files":[{"name":"notes.md","kind":"context","content":"No overtime."}]
                }
            }
        })
        .to_string(),
        json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"list_experiences","arguments":{"project_id":PROJECT_ID}}}).to_string(),
        json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"get_experience_status","arguments":{"experience_id":EXPERIENCE_ID}}}).to_string(),
        json!({
            "jsonrpc":"2.0","id":10,"method":"tools/call",
            "params":{
                "name":"update_experience",
                "arguments":{
                    "experience_id":EXPERIENCE_ID,
                    "message":"Added fresh batch.",
                    "kind":"data",
                    "files":[{"path": safe_csv.to_string_lossy(), "kind": "data"}]
                }
            }
        })
        .to_string(),
        json!({"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"set_experience_state","arguments":{"experience_id":EXPERIENCE_ID,"action":"serve"}}}).to_string(),
        json!({
            "jsonrpc":"2.0","id":12,"method":"tools/call",
            "params":{
                "name":"decide",
                "arguments":{
                    "experience_id":EXPERIENCE_ID,
                    "state":{"queue":5},
                    "session_id":"mcp-sess-1",
                    "reset_session":true,
                    "feedback":{"prev_reward":0.5,"trial_idx":1,"trial_tick":3}
                }
            }
        })
        .to_string(),
        json!({"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"ask_experience","arguments":{"experience_id":EXPERIENCE_ID,"question":"Which lane?"}}}).to_string(),
        json!({"jsonrpc":"2.0","id":14,"method":"tools/call","params":{"name":"report_outcome","arguments":{"decision_id":DECISION_ID,"reward":1.25}}}).to_string(),
        // Guardrail checks -> all must return isError: true
        json!({"jsonrpc":"2.0","id":15,"method":"tools/call","params":{"name":"create_experience","arguments":{"project_id":PROJECT_ID,"brief":"Leak","files":[{"path": secret_env.to_string_lossy()}]}}}).to_string(),
        json!({"jsonrpc":"2.0","id":16,"method":"tools/call","params":{"name":"update_experience","arguments":{"experience_id":EXPERIENCE_ID,"message":"Leak","files":[{"path": secret_access.to_string_lossy()}]}}}).to_string(),
        json!({"jsonrpc":"2.0","id":17,"method":"tools/call","params":{"name":"create_experience","arguments":{"project_id":PROJECT_ID,"brief":"Caps","capabilities":{"runtime":"experience_runtime"}}}}).to_string(),
        json!({"jsonrpc":"2.0","id":18,"method":"tools/call","params":{"name":"open_experience_pr","arguments":{"experience_id":EXPERIENCE_ID}}}).to_string(),
    ]
    .join("\n")
        + "\n";

    let (code, stdout, stderr) = run_spine_in(ws.path(), &stub.url, &["mcp"], &mcp_input);
    assert_eq!(code, 0, "stderr: {stderr}");

    let lines: Vec<Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("bad JSON line ({e}): {l}")))
        .collect();
    // 18 requests with ids (notification has no response)
    assert_eq!(lines.len(), 18, "stdout: {stdout}");

    // 1. initialize returns clean instructions with zero GitHub/PR text
    let init = &lines[0]["result"];
    assert_eq!(init["serverInfo"]["name"], "spine");
    let instructions = init["instructions"].as_str().unwrap();
    assert!(instructions.starts_with("Spine by Cerebellar is an always-on training learner"));
    assert!(instructions.contains("next_step"));
    assert!(!instructions.to_lowercase().contains("github"));
    assert!(!instructions.to_lowercase().contains("pull request"));

    // 2. tools/list exposes STRICTLY the 12 core tools
    let tools = lines[1]["result"]["tools"].as_array().unwrap();
    let tool_names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(
        tool_names,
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
    let tools_json = serde_json::to_string(tools).unwrap();
    let tools_lower = tools_json.to_lowercase();
    for forbidden in [
        "open_experience_pr",
        "github",
        "capabilities",
        "experience_runtime",
        "entity_transformer",
        "create_task",
        "gpu",
    ] {
        assert!(
            !tools_lower.contains(forbidden),
            "schema leaked {forbidden}"
        );
    }

    // 3. All 12 tool calls succeed with zero forbidden leaks
    for line in &lines[2..=13] {
        assert!(
            line["result"].get("isError").is_none(),
            "tool call id={} failed: {}",
            line["id"],
            line
        );
        let text = line["result"]["content"][0]["text"].as_str().unwrap();
        for forbidden in [
            "experience_runtime",
            "entity_transformer",
            "bundle_version",
            "project_memory",
            "search_stats",
            "lanes.so",
            "github_repo",
            "used_gpu_hours",
            "cap_gpu_hours",
            "gpu_hours_used",
            "cpu_hours_used",
        ] {
            assert!(
                !text.contains(forbidden),
                "tool call id={} leaked {forbidden}: {text}",
                line["id"]
            );
        }
    }

    // Experience results carry the stable code name next to the experience's own name.
    let tool_json = |line: &Value| -> Value {
        serde_json::from_str(line["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    assert_eq!(
        tool_json(&lines[4])["experiences"][0]["code_name"],
        CODE_NAME
    );
    assert_eq!(tool_json(&lines[6])["code_name"], CODE_NAME);
    assert_eq!(
        tool_json(&lines[7])["experiences"][0]["code_name"],
        CODE_NAME
    );
    let status = tool_json(&lines[8]);
    assert_eq!(status["code_name"], CODE_NAME);
    assert_eq!(status["serving"]["model_code_name"], MODEL_CODE_NAME);
    assert_eq!(status["name"], "Delivery routing");
    for (tool, desc) in tools.iter().map(|t| {
        (
            t["name"].as_str().unwrap(),
            t["description"].as_str().unwrap(),
        )
    }) {
        if matches!(
            tool,
            "create_experience" | "list_experiences" | "get_experience_status"
        ) {
            assert!(
                desc.contains("code_name"),
                "{tool} should mention code_name: {desc}"
            );
        }
    }
    assert!(instructions.contains("code name"));

    // Verify local file uploads actually occurred for safe files only (2 uploads total)
    assert_eq!(stub.state.lock().unwrap().uploaded_blobs.len(), 2);

    // 4. Guardrails rejected secret files, unknown args (`capabilities`), and removed PR tool
    for line in &lines[14..=17] {
        assert_eq!(
            line["result"]["isError"], true,
            "expected error for id={}: {}",
            line["id"], line
        );
    }
}

#[test]
fn cli_usage_renders_table_json_and_degrades_calmly_on_404() {
    let stub = StubServer::start();

    let (code, stdout, stderr) = run_spine(&stub.url, &["usage", "--days", "7"], "");
    assert_eq!(code, 0, "stderr: {stderr}");
    for want in [
        "Token Usage (last 7 days)",
        "84,200 tokens",
        "412,900 tokens",
        "1,248,500 tokens",
        "318,400 tokens · 2,340 requests",
        "2026-12-18",
        "Delivery routing",
        "● Live",
    ] {
        assert!(stdout.contains(want), "missing {want:?}:\n{stdout}");
    }

    let (code, stdout, stderr) = run_spine(&stub.url, &["usage", "--days", "14", "--json"], "");
    assert_eq!(code, 0, "stderr: {stderr}");
    let parsed: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(parsed["window_days"], 14);
    assert_eq!(parsed["totals"]["today_tokens"], 84200);
    assert_eq!(parsed["totals"]["serving_requests_all_time"], 2340);
    assert_eq!(parsed["by_experience"][0]["served"], true);

    stub.state.lock().unwrap().usage_supported = false;
    let (code, stdout, stderr) = run_spine(&stub.url, &["usage"], "");
    assert_eq!(
        code, 0,
        "404 table mode should degrade calmly; stderr: {stderr}"
    );
    assert!(
        stdout.contains("not available on this server yet"),
        "stdout: {stdout}"
    );
}
