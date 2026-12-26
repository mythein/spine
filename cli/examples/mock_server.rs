//! A local stand-in for the Spine API, for trying the CLI/TUI and capturing showcase GIFs.
//!
//! Default mode serves a realistic **superhuman learning** story (`Lean 4 Multi-Step Proof
//! Planner`, crossing baseline `1.84` around iteration 24 and reaching `4.25` — `+2.41` vs
//! baseline — before serving live decisions at `0.14 ms`).
//!
//! ```text
//! cargo run --example mock_server -- 127.0.0.1:8787
//! SPINE_BASE_URL=http://127.0.0.1:8787 SPINE_API_KEY=mock-key-alpha-0000 cargo run --bin spine
//! ```
//!
//! Env flags:
//! - `SPINE_MOCK_MODE=legacy` — run the older integration-test mock (`tests/support/mock.rs`)
//! - `SPINE_DEMO_FIXED_STEP=<4..96>` — freeze the hero curve at a specific iteration
//! - `SPINE_DEMO_POLL_ADVANCE=<n>` — iterations added per `/status` poll (default `8`)

#[path = "../tests/support/mock.rs"]
mod mock;

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use time::{Duration as TimeDuration, OffsetDateTime};
use tiny_http::{Header, Method, Request, Response, Server};

const HERO_ID: &str = "exp-lean4-planner";
const HERO_BASELINE: f64 = 1.84;
const HERO_TOTAL_STEPS: u64 = 96;
const HERO_TOTAL_ROUNDS: u64 = 12;
const LEGAL_VERSION: &str = "2026-12-19";

struct DemoState {
    step: u64,
    fixed_step: Option<u64>,
    advance: u64,
    paused: bool,
    serving_live: bool,
    decisions_count: u64,
    updates: Vec<Value>,
}

impl DemoState {
    fn new() -> Self {
        let fixed_step = std::env::var("SPINE_DEMO_FIXED_STEP")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|s| s.clamp(4, HERO_TOTAL_STEPS));
        let advance = std::env::var("SPINE_DEMO_POLL_ADVANCE")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(8);
        let initial = fixed_step.unwrap_or(16);
        let now = OffsetDateTime::now_utc();
        Self {
            step: initial,
            fixed_step,
            advance,
            paused: false,
            serving_live: initial >= HERO_TOTAL_STEPS,
            decisions_count: if initial >= HERO_TOTAL_STEPS { 1842 } else { 0 },
            updates: vec![
                json!({
                    "update_id": "upd-1",
                    "seq": 1,
                    "kind": "brief",
                    "message": "Train a multi-step proof planner on 240 olympiad inequality theorems.",
                    "created_at": ago_iso(now, 24),
                }),
                json!({
                    "update_id": "upd-2",
                    "seq": 2,
                    "kind": "data",
                    "message": "Imported 240 scored proof traces from formal-math/olympiad-ineq.",
                    "created_at": ago_iso(now, 14),
                }),
            ],
        }
    }

    fn current_step(&mut self, advance_on_poll: bool) -> u64 {
        if let Some(fixed) = self.fixed_step {
            return fixed;
        }
        let s = self.step;
        if advance_on_poll && !self.paused && self.step < HERO_TOTAL_STEPS {
            self.step = (self.step + self.advance).min(HERO_TOTAL_STEPS);
            if self.step >= HERO_TOTAL_STEPS {
                self.serving_live = true;
                self.decisions_count = self.decisions_count.max(1842);
            }
        }
        s
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let address = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .cloned()
        .unwrap_or_else(|| "127.0.0.1:8787".to_string());
    let legacy = args.iter().any(|a| a == "--legacy")
        || std::env::var("SPINE_MOCK_MODE")
            .map(|v| v.eq_ignore_ascii_case("legacy"))
            .unwrap_or(false);

    if legacy {
        let server = mock::MockServer::start_on(&address);
        println!("Mock Spine API (legacy) listening on {}", server.url);
        println!("API key: {}", mock::VALID_KEY);
        server.wait();
        return;
    }

    let server = Server::http(&address).expect("mock showcase server can bind");
    let port = server.server_addr().to_ip().expect("listens on IP").port();
    let url = format!("http://127.0.0.1:{port}");
    println!("Mock Spine Showcase API listening on {url}");
    println!("API key: {}", mock::VALID_KEY);
    println!("Hero experience: {HERO_ID} (Lean 4 Multi-Step Proof Planner)");
    println!(
        "Curve: current {HERO_BASELINE:.2} -> peak 4.25 (+2.41 vs current) · live serving 0.14 ms"
    );

    let state = Arc::new(Mutex::new(DemoState::new()));
    for request in server.incoming_requests() {
        handle(request, &state);
    }
}

fn ago_iso(now: OffsetDateTime, mins: i64) -> String {
    let ts = now - TimeDuration::minutes(mins);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        ts.year(),
        u8::from(ts.month()),
        ts.day(),
        ts.hour(),
        ts.minute(),
        ts.second()
    )
}

fn hero_payload(
    now: OffsetDateTime,
    step: u64,
    paused: bool,
    serving_live: bool,
    decisions: u64,
) -> Value {
    let finished = step >= HERO_TOTAL_STEPS;
    let stage = if paused {
        "paused"
    } else if finished {
        "ready"
    } else {
        "training"
    };
    let round = ((step * HERO_TOTAL_ROUNDS) / HERO_TOTAL_STEPS).clamp(1, HERO_TOTAL_ROUNDS);

    let mut points = Vec::new();
    let mut checkpoints = Vec::new();
    let mut best_score = f64::NEG_INFINITY;
    let mut best_step = 0u64;
    let mut best_round = 1u64;
    let mut score_at_48 = 0.0_f64;
    let mut score_at_80 = 0.0_f64;

    let mut s = 4u64;
    while s <= step {
        let t = s as f64 / HERO_TOTAL_STEPS as f64;
        // Starts well below baseline (1.03), crosses 1.84 at iter 24 (round 3),
        // converges cleanly at 4.25 (+2.41 vs baseline).
        let raw_curve = 0.96 + 3.49 * (1.0 - (-2.85 * t.powf(1.55)).exp());
        let ripple = if s >= HERO_TOTAL_STEPS {
            0.0
        } else {
            ((s as f64 * 0.25).sin() * 0.07 + (s as f64 * 0.13).cos() * 0.03) * (1.0 - 0.75 * t)
        };
        let policy = ((raw_curve + ripple).min(4.25) * 100.0).round() / 100.0;
        let selection = ((policy - 0.19 * (1.0 - 0.25 * t)) * 100.0).round() / 100.0;
        let diff = ((policy - HERO_BASELINE) * 100.0).round() / 100.0;
        let eps = (340.0 + 78.0 * t + (s as f64 * 0.31).sin() * 11.0).round();
        let r = ((s * HERO_TOTAL_ROUNDS) / HERO_TOTAL_STEPS).clamp(1, HERO_TOTAL_ROUNDS);
        if s == 48 {
            score_at_48 = policy;
        }
        if s == 80 {
            score_at_80 = policy;
        }
        points.push(json!({
            "step": s,
            "round": r,
            "elapsed_seconds": s as f64 * 5.2,
            "policy_score": policy,
            "selection_score": selection,
            "baseline_score": HERO_BASELINE,
            "difference": diff,
            "episodes_per_sec": eps,
        }));
        if policy > best_score {
            best_score = policy;
            best_step = s;
            best_round = r;
        }
        if s.is_multiple_of(16) || (finished && s == HERO_TOTAL_STEPS) {
            checkpoints.push(json!({
                "name": format!("round-{r:02}"),
                "round": r,
                "step": s,
                "score": policy,
                "difference": diff,
                "best": false,
            }));
        }
        s += 4;
    }

    if let Some((idx, _)) = checkpoints.iter().enumerate().max_by(|(_, a), (_, b)| {
        a["score"]
            .as_f64()
            .unwrap_or(f64::NEG_INFINITY)
            .total_cmp(&b["score"].as_f64().unwrap_or(f64::NEG_INFINITY))
    }) {
        checkpoints[idx]["best"] = json!(true);
    }

    let mut events = vec![json!({
        "elapsed_seconds": 4.0,
        "kind": "stage",
        "message": "Started training on 240 imported Lean 4 theorem traces.",
    })];
    if step >= 24 {
        events.push(json!({
            "elapsed_seconds": 124.0,
            "kind": "eval",
            "message": "Eval round 3: crossed 1.84 current approach · ahead of current",
        }));
    }
    if step >= 48 {
        let d48 = ((score_at_48 - HERO_BASELINE) * 100.0).round() / 100.0;
        events.push(json!({
            "elapsed_seconds": 250.0,
            "kind": "eval",
            "message": format!("Eval round 6: {score_at_48:.2} (+{d48:.2} vs current) · new best"),
        }));
    }
    if step >= 80 {
        let d80 = ((score_at_80 - HERO_BASELINE) * 100.0).round() / 100.0;
        events.push(json!({
            "elapsed_seconds": 416.0,
            "kind": "eval",
            "message": format!("Eval round 10: {score_at_80:.2} (+{d80:.2} vs current) · new best"),
        }));
    }

    let best_diff = ((best_score - HERO_BASELINE) * 100.0).round() / 100.0;
    let live = serving_live && !paused;
    if finished && live {
        events.push(json!({
            "elapsed_seconds": 502.0,
            "kind": "stage",
            "message": format!("New test cases (+{best_diff:.2} vs current) · serving live at 0.14 ms"),
        }));
    }

    let pct = if finished {
        100
    } else {
        (step * 100 / HERO_TOTAL_STEPS).min(99)
    };
    let elapsed = step as f64 * 5.2 + if finished { 8.0 } else { 0.0 };
    let eta = if finished || paused {
        0.0
    } else {
        (HERO_TOTAL_STEPS.saturating_sub(step) as f64) * 5.2
    };

    json!({
        "experience_id": HERO_ID,
        "project_id": "p-math",
        "project_slug": "formal-math",
        "name": "Lean 4 Multi-Step Proof Planner",
        "code_name": "M-v13-moonwalk-exp-midi-en-3fa9c2",
        "stage": stage,
        "progress_percent": pct,
        "summary": if paused {
            "Paused by user."
        } else if finished && live {
            "Beats your current approach by +2.41 on new test cases and serves live at 0.14 ms."
        } else {
            "Training round in progress on 240 Lean 4 olympiad theorems."
        },
        "started_at": ago_iso(now, 11),
        "updated_at": ago_iso(now, if finished { 1 } else { 2 }),
        "auto_serve": true,
        "serving": {
            "live": live,
            "status": if live { "live" } else { "off" },
            "decisions_count": decisions,
            "latency_ms": if live { json!(0.14) } else { Value::Null },
            "supports_sessions": true,
            "supports_feedback": true,
            "supports_chat": true,
            "model_code_name": "M-v13-moonwalk-mod-midi-en-6c2e90",
        },
        "improvement": {
            "verdict": if best_diff > 0.0 { "improved" } else { "inconclusive" },
            "headline": if best_diff > 0.0 {
                format!("Beats your current approach by +{best_diff:.2} on new test cases.")
            } else {
                "Climbing toward your current approach on new test cases.".to_string()
            },
        },
        "training": {
            "round": round,
            "total_rounds": HERO_TOTAL_ROUNDS,
            "step": step,
            "total_steps": HERO_TOTAL_STEPS,
            "episodes": step * 2_304,
            "beats_baseline": best_diff > 0.0,
            "elapsed_seconds": elapsed,
            "eta_seconds": eta,
            "actors": 128,
            "episodes_per_sec": if finished { 412.0 } else { 398.0 },
            "best": {
                "round": best_round,
                "step": best_step,
                "score": best_score,
                "difference": best_diff,
            },
            "points": points,
            "checkpoints": checkpoints,
            "events": events,
            "learned": [
                "Decomposing olympiad inequalities into AM-GM and Cauchy subgoals lifted proof closure by +18.4%.",
                "Early lemma pruning cut dead-end tactic branches by 31% without losing recall.",
            ],
        },
    })
}

fn usage_payload(now: OffsetDateTime, window_days: u16) -> Value {
    let totals_seq: [(u64, u64, u64); 14] = [
        (28_400, 8_200, 48),
        (34_100, 11_400, 62),
        (19_800, 6_500, 39),
        (46_200, 14_900, 88),
        (52_900, 17_200, 104),
        (38_600, 12_800, 74),
        (61_500, 21_400, 126),
        (48_200, 15_600, 94),
        (54_800, 18_900, 112),
        (63_400, 22_100, 134),
        (49_600, 16_800, 102),
        (72_100, 26_400, 158),
        (68_900, 23_800, 148),
        (84_200, 24_600, 142),
    ];
    let take = (window_days as usize).min(totals_seq.len());
    let slice = &totals_seq[totals_seq.len() - take..];
    let mut daily = Vec::with_capacity(slice.len());
    for (idx, (total, serving, reqs)) in slice.iter().enumerate() {
        let day = (now - TimeDuration::days((slice.len() - 1 - idx) as i64)).date();
        let date_str = format!(
            "{:04}-{:02}-{:02}",
            day.year(),
            u8::from(day.month()),
            day.day()
        );
        let training = total.saturating_sub(*serving);
        let prompt = (*total * 66) / 100;
        let completion = total.saturating_sub(prompt);
        daily.push(json!({
            "date": date_str,
            "total_tokens": total,
            "prompt_tokens": prompt,
            "completion_tokens": completion,
            "serving_tokens": serving,
            "training_tokens": training,
            "serving_requests": reqs,
        }));
    }
    json!({
        "organization_id": mock::ORG_ID,
        "window_days": window_days,
        "totals": {
            "all_time_tokens": 1_248_500,
            "today_tokens": 84_200,
            "week_tokens": 412_900,
            "serving_tokens": 318_400,
            "serving_today_tokens": 24_600,
            "serving_week_tokens": 148_200,
            "training_tokens": 930_100,
            "training_today_tokens": 59_600,
            "training_week_tokens": 264_700,
            "serving_requests_all_time": 2_340,
            "serving_requests_today": 142,
            "serving_requests_week": 890,
        },
        "daily": daily,
        "by_experience": [
            {
                "experience_id": HERO_ID,
                "experience_name": "Lean 4 Multi-Step Proof Planner",
                "served": true,
                "updated_at": ago_iso(now, 1),
                "total_tokens": 468_200,
                "serving_tokens": 112_400,
                "serving_requests": 842,
                "last_used_at": ago_iso(now, 1),
            },
            {
                "experience_id": "exp-minif2f-search",
                "experience_name": "MiniF2F Proof Search",
                "served": true,
                "updated_at": ago_iso(now, 6),
                "total_tokens": 392_100,
                "serving_tokens": 148_600,
                "serving_requests": 1_094,
                "last_used_at": ago_iso(now, 6),
            },
            {
                "experience_id": "exp-ineq-router",
                "experience_name": "Inequality Tactic Router",
                "served": true,
                "updated_at": ago_iso(now, 18),
                "total_tokens": 218_400,
                "serving_tokens": 57_400,
                "serving_requests": 404,
                "last_used_at": ago_iso(now, 18),
            },
            {
                "experience_id": "exp-algebra-planner",
                "experience_name": "Algebra Lemma Planner",
                "served": false,
                "updated_at": ago_iso(now, 95),
                "total_tokens": 169_800,
                "serving_tokens": 0,
                "serving_requests": 0,
                "last_used_at": ago_iso(now, 95),
            },
        ],
    })
}

fn respond_json(request: Request, status: u16, value: Value) {
    let mut response = Response::from_data(value.to_string().into_bytes()).with_status_code(status);
    response
        .add_header(Header::from_bytes("Content-Type", "application/json").expect("valid header"));
    let _ = request.respond(response);
}

fn handle(mut request: Request, state: &Arc<Mutex<DemoState>>) {
    let method = request.method().clone();
    let target = request.url().to_string();
    let api_key = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("X-API-Key"))
        .map(|h| h.value.as_str().to_string());
    let mut body = String::new();
    let _ = request.as_reader().read_to_string(&mut body);

    if api_key.as_deref() != Some(mock::VALID_KEY) {
        respond_json(request, 401, json!({"detail": "Invalid API key"}));
        return;
    }

    let (path, query_str) = target.split_once('?').unwrap_or((&target, ""));
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let now = OffsetDateTime::now_utc();
    let mut demo = state.lock().expect("demo state lock");

    let (status, payload) = match (method, segments.as_slice()) {
        (Method::Get, ["v1", "auth", "apikey", "me"]) => (
            200,
            json!({
                "key_id": mock::KEY_ID,
                "name": "spine-showcase",
                "details": {
                    "org_details": {"id": mock::ORG_ID, "name": "Cerebellar Lab"},
                    "user_details": {"id": mock::USER_ID, "email": "ada@cerebellar.si"},
                },
            }),
        ),
        (Method::Get, ["v1", "auth", "whoami"]) => (
            200,
            json!({
                "email": "ada@cerebellar.si",
                "user_id": mock::USER_ID,
                "org_id": mock::ORG_ID,
                "org_name": "Cerebellar Lab",
                "org_kind": "organization",
                "org_role": "owner",
                "legal_accepted_version": LEGAL_VERSION,
                "legal_accepted_at": ago_iso(now, 60),
                "required_legal_version": LEGAL_VERSION,
            }),
        ),
        (Method::Post, ["v1", "auth", "legal", "accept"]) => (
            200,
            json!({
                "legal_accepted_version": LEGAL_VERSION,
                "legal_accepted_at": ago_iso(now, 0),
                "required_legal_version": LEGAL_VERSION,
            }),
        ),
        (Method::Get, ["v1", "orgs"]) => (
            200,
            json!({
                "organizations": [{
                    "id": mock::ORG_ID,
                    "name": "Cerebellar Lab",
                    "kind": "organization",
                    "role": "owner",
                    "member_count": 4,
                    "active": true,
                    "created_at": ago_iso(now, 60 * 24 * 30),
                }],
                "pending_invitations": [],
            }),
        ),
        (Method::Get, ["v1", "billing", "balance"]) => (
            200,
            json!({
                "currency": "USD",
                "balance_micros": 240_000_000,
                "balance_usd": "240.00",
            }),
        ),
        (Method::Get, ["v1", "billing", "prices"]) => (200, json!({"prices": []})),
        (Method::Get, ["v1", "usage", "tokens"]) => {
            let days = query_str
                .split('&')
                .find_map(|kv| kv.strip_prefix("days="))
                .and_then(|v| v.parse::<u16>().ok())
                .unwrap_or(14)
                .clamp(1, 90);
            (200, usage_payload(now, days))
        }
        (Method::Get, ["v1", "projects"]) => (
            200,
            json!({
                "projects": [
                    {"project_id": "p-math", "slug": "formal-math", "name": "Formal Math", "experience_count": 3, "updated_at": ago_iso(now, 1)},
                    {"project_id": "p-cas", "slug": "symbolic-cas", "name": "Symbolic CAS", "experience_count": 2, "updated_at": ago_iso(now, 18)},
                    {"project_id": "p-bench", "slug": "theorem-bench", "name": "Theorem Bench", "experience_count": 2, "updated_at": ago_iso(now, 180)},
                ],
            }),
        ),
        (Method::Get, ["v1", "experiences"]) => {
            let s = demo.current_step(false);
            let finished = s >= HERO_TOTAL_STEPS;
            let hero_stage = if demo.paused {
                "paused"
            } else if finished {
                "ready"
            } else {
                "training"
            };
            (
                200,
                json!({
                    "experiences": [
                        {
                            "experience_id": HERO_ID,
                            "project_id": "p-math",
                            "project_slug": "formal-math",
                            "name": "Lean 4 Multi-Step Proof Planner",
                            "code_name": "M-v13-moonwalk-exp-midi-en-3fa9c2",
                            "stage": hero_stage,
                            "served": demo.serving_live && !demo.paused,
                            "summary": if finished {
                                "Beats your current approach by +2.41 on new test cases · serving live."
                            } else {
                                "Training round in progress on 240 Lean 4 olympiad theorems."
                            },
                            "updated_at": ago_iso(now, 1),
                        },
                        {
                            "experience_id": "exp-minif2f-search",
                            "project_id": "p-math",
                            "project_slug": "formal-math",
                            "name": "MiniF2F Proof Search",
                            "code_name": "M-v13-lantern-exp-mini-en-8b01de",
                            "stage": "ready",
                            "served": true,
                            "summary": "Serving live with +22.4% closure gain.",
                            "updated_at": ago_iso(now, 6),
                        },
                        {
                            "experience_id": "exp-algebra-planner",
                            "project_id": "p-math",
                            "project_slug": "formal-math",
                            "name": "Algebra Lemma Planner",
                            "code_name": "M-v13-harbor-exp-midi-en-41c7a0",
                            "stage": "ready",
                            "served": false,
                            "summary": "Training finished and a model is ready.",
                            "updated_at": ago_iso(now, 95),
                        },
                        {
                            "experience_id": "exp-ineq-router",
                            "project_id": "p-cas",
                            "project_slug": "symbolic-cas",
                            "name": "Inequality Tactic Router",
                            "code_name": "M-v13-saffron-exp-mini-en-9e2d14",
                            "stage": "ready",
                            "served": true,
                            "summary": "Serving live.",
                            "updated_at": ago_iso(now, 18),
                        },
                        {
                            "experience_id": "exp-groebner",
                            "project_id": "p-cas",
                            "project_slug": "symbolic-cas",
                            "name": "Groebner Basis Orderer",
                            "code_name": "M-v13-quartz-exp-maxi-en-c03b5f",
                            "stage": "ready",
                            "served": false,
                            "summary": "Model ready.",
                            "updated_at": ago_iso(now, 180),
                        },
                        {
                            "experience_id": "exp-putnam-rank",
                            "project_id": "p-bench",
                            "project_slug": "theorem-bench",
                            "name": "Putnam Hint Ranker",
                            "code_name": "M-v13-juniper-exp-mini-en-5d8e21",
                            "stage": "ready",
                            "served": false,
                            "summary": "Model ready.",
                            "updated_at": ago_iso(now, 300),
                        },
                        {
                            "experience_id": "exp-premise-score",
                            "project_id": "p-bench",
                            "project_slug": "theorem-bench",
                            "name": "Premise Relevance Scorer",
                            "code_name": "M-v13-meadow-exp-midi-en-b7a4f9",
                            "stage": "paused",
                            "served": false,
                            "summary": "Paused by user.",
                            "updated_at": ago_iso(now, 720),
                        },
                    ],
                }),
            )
        }
        (Method::Get, ["v1", "experiences", HERO_ID, "status"]) => {
            let s = demo.current_step(true);
            (
                200,
                hero_payload(now, s, demo.paused, demo.serving_live, demo.decisions_count),
            )
        }
        (Method::Get, ["v1", "experiences", id, "status"]) => (
            200,
            json!({
                "experience_id": id,
                "project_id": "p-math",
                "project_slug": "formal-math",
                "name": id,
                "stage": "ready",
                "progress_percent": 100,
                "summary": "Model ready and available for serving.",
                "updated_at": ago_iso(now, 12),
                "serving": {"live": true, "status": "live", "decisions_count": 412, "latency_ms": 0.21},
            }),
        ),
        (Method::Get, ["v1", "experiences", _, "updates"]) => {
            (200, json!({"updates": demo.updates}))
        }
        (Method::Post, ["v1", "experiences", _, "updates"]) => {
            let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let seq = demo.updates.len() + 1;
            let msg = parsed
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Updated brief.");
            let kind = parsed
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("progress");
            demo.updates.push(json!({
                "update_id": format!("upd-{seq}"),
                "seq": seq,
                "kind": kind,
                "message": msg,
                "created_at": ago_iso(now, 0),
            }));
            (
                200,
                json!({
                    "experience_id": HERO_ID,
                    "update_seq": seq,
                    "stage": "training",
                    "resume_action": "continued",
                    "summary": "Update recorded and folded into the active round.",
                }),
            )
        }
        (Method::Post, ["v1", "experiences", _, "state"]) => {
            let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            match parsed.get("action").and_then(Value::as_str) {
                Some("pause") => demo.paused = true,
                Some("resume") => demo.paused = false,
                Some("serve") => demo.serving_live = true,
                Some("stop_serving") => demo.serving_live = false,
                _ => {}
            }
            let s = demo.current_step(false);
            (
                200,
                hero_payload(now, s, demo.paused, demo.serving_live, demo.decisions_count),
            )
        }
        (Method::Post, ["v1", "experiences", _, "decide"]) => {
            demo.decisions_count += 1;
            (
                200,
                json!({
                    "decision_id": mock::DECISION_ID,
                    "action": {"tactic": "nlinarith", "lemma": "sq_nonneg"},
                    "confidence": 0.964,
                    "value": 4.21,
                    "latency_ms": 0.14,
                    "alternatives": [
                        {"action": {"tactic": "nlinarith", "lemma": "sq_nonneg"}, "probability": 0.964},
                        {"action": {"tactic": "positivity", "lemma": "add_nonneg"}, "probability": 0.028},
                    ],
                }),
            )
        }
        (Method::Post, ["v1", "experiences", _, "ask"]) => (
            200,
            json!({
                "answer": "Normalize with a+b+c=1, apply AM-GM on pairwise terms, then close the polynomial remainder with nlinarith (94.2% confidence).",
                "decision": {
                    "action": {"tactic": "nlinarith", "lemma": "sq_nonneg"},
                    "confidence": 0.964,
                    "value": 4.21,
                    "latency_ms": 0.14,
                },
            }),
        ),
        (Method::Post, ["v1", "outcomes"]) => (
            201,
            json!({
                "decision_id": mock::DECISION_ID,
                "recorded": true,
                "recorded_at": ago_iso(now, 0),
            }),
        ),
        _ => (404, json!({"detail": "Not Found"})),
    };

    respond_json(request, status, payload);
}
