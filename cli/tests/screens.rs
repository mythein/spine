//! A test server holding an example account, for trying the full-screen interface by hand
//! and for the pictures in the README. It is not part of the suite: start it with
//!
//!     cargo test -p spine-cli --test screens -- --ignored --nocapture
//!
//! and, in another terminal, open the interface against it:
//!
//!     SPINE_BASE_URL=http://127.0.0.1:8798 SPINE_API_KEY=mock-key-alpha-0000 cargo run -p spine-cli
//!
//! Leave out SPINE_API_KEY (and point SPINE_CREDENTIALS_FILE at an empty folder) to see the
//! sign-in screen; the test server's key is mock-key-alpha-0000. Nothing reaches Spine.
//!
//! The account is a made-up grocery chain, Valecrest Foods, training a model to order fresh
//! stock for its stores and another to plan its delivery vans. `/watch run-7c41` follows the
//! routing run to its end.

mod support;

use serde_json::{json, Value};
use support::mock::MockServer;

const ME: &str = "maya@valecrest.example";

fn file(name: &str, kind: &str, size_bytes: u64) -> Value {
    json!({"id": format!("file-{name}"), "name": name, "kind": kind, "status": "ready", "size_bytes": size_bytes})
}

fn task(id: &str, name: &str, goal: &str, updated_at: &str, files: Vec<Value>) -> Value {
    json!({
        "id": id, "name": name, "goal": goal, "created_via": "console", "created_by": ME,
        "created_at": updated_at, "updated_at": updated_at, "files": files,
    })
}

#[allow(clippy::too_many_arguments)]
fn run(
    id: &str,
    task_id: &str,
    task_name: &str,
    status: &str,
    stage: &str,
    progress: u64,
    message: &str,
    created_at: &str,
) -> Value {
    let over = !matches!(status, "queued" | "running");
    json!({
        "id": id, "task_id": task_id, "task_name": task_name, "status": status, "stage": stage,
        "progress": progress, "message": message, "max_gpu_hours": 4.0, "profile": "balanced",
        "cancel_requested": false, "result": null, "stages": [], "created_via": "api_key",
        "created_by": ME, "created_at": created_at, "started_at": created_at,
        "finished_at": if over { json!(created_at) } else { json!(null) }, "updated_at": created_at,
    })
}

fn rfc3339_offset(base_hour: u8, base_min: u8, add_secs: u64) -> String {
    let total = u64::from(base_hour) * 3600 + u64::from(base_min) * 60 + add_secs;
    let h = (total / 3600) % 24;
    let m = (total % 3600) / 60;
    let s = total % 60;
    format!("2026-12-13T{h:02}:{m:02}:{s:02}Z")
}

/// Deterministic, mathematically consistent 8-round (64-iteration) RL progression
/// for Valecrest Foods' Delivery routing run (`run-7c41`).
fn routing_metrics(up_to_step: u64, finished_eval: bool) -> Value {
    let total_iterations = 64u64;
    let total_rounds = 8u64;
    let baseline = -912.0_f64;
    let denom = 1.0 - (-1.65_f64).exp();

    let mut history = Vec::new();
    let mut checkpoints = Vec::new();
    let mut events = vec![json!({
        "at": rfc3339_offset(8, 2, 4),
        "elapsed_seconds": 4.0,
        "kind": "stage",
        "message": "Training started on Delivery routing",
    })];

    let mut best_score = f64::NEG_INFINITY;
    let mut best_step = 0u64;
    let mut best_round = 0u64;
    let mut best_diff = 0.0_f64;

    for step in 0..=up_to_step.min(total_iterations) {
        let t = step as f64 / total_iterations as f64;
        let round = step / 8;
        let elapsed = 4.0 + step as f64 * 6.0;
        let curve = -944.0 + 132.0 * (1.0 - (-1.65 * t).exp()) / denom;
        let noise = if step == 0 || step == total_iterations {
            0.0
        } else {
            ((step as f64 * 1.7).sin() * 2.6 + (step as f64 * 0.63).cos() * 1.4) * (1.0 - t * 0.45)
        };
        let policy = ((curve + noise) * 10.0).round() / 10.0;
        let diff = ((policy - baseline) * 10.0).round() / 10.0;
        let margin = ((29.0 - 5.0 * t) * 10.0).round() / 10.0;
        let episodes = step * 1500;
        let eps = if step == 0 {
            0.0
        } else {
            let ramp = (step as f64 / 10.0).min(1.0);
            let rate = 195.0 + 66.0 * ramp - 14.0 * t
                + (step as f64 * 0.45).sin() * 8.0
                + (step as f64 * 1.1).cos() * 4.0;
            (rate * 10.0).round() / 10.0
        };

        let selection = if step.is_multiple_of(2) || step == total_iterations {
            let offset = -6.5 * (1.0 - 0.35 * t) + (step as f64 * 0.9).cos() * 1.8;
            Some(((policy + offset) * 10.0).round() / 10.0)
        } else {
            None
        };

        let mut pt = json!({
            "step": step,
            "round": round,
            "elapsed_seconds": elapsed,
            "policy_score": policy,
            "baseline_score": baseline,
            "difference": diff,
            "margin": margin,
            "episodes": episodes,
            "episodes_per_sec": eps,
        });
        if let Some(sel) = selection {
            pt["selection_score"] = json!(sel);
        }
        history.push(pt);

        if policy > best_score {
            best_score = policy;
            best_step = step;
            best_round = round;
            best_diff = diff;
        }

        if step.is_multiple_of(8) {
            let at = rfc3339_offset(8, 2, elapsed.round() as u64);
            let is_new_best = policy >= best_score - 1e-6 && step > 0;
            checkpoints.push(json!({
                "name": format!("round-{round}"),
                "round": round,
                "step": step,
                "score": policy,
                "difference": diff,
                "best": false,
                "at": at,
            }));
            let sign = if diff >= 0.0 { "+" } else { "" };
            let suffix = if is_new_best { " · best" } else { "" };
            events.push(json!({
                "at": at,
                "elapsed_seconds": elapsed,
                "kind": "eval",
                "message": format!("Eval round {round}: {policy:.1} ({sign}{diff:.1} vs base){suffix}"),
            }));
        }
    }

    // Mark the highest-scoring checkpoint as best.
    if let Some((best_idx, _)) = checkpoints.iter().enumerate().max_by(|(_, a), (_, b)| {
        a["score"]
            .as_f64()
            .unwrap_or(f64::NEG_INFINITY)
            .total_cmp(&b["score"].as_f64().unwrap_or(f64::NEG_INFINITY))
    }) {
        checkpoints[best_idx]["best"] = json!(true);
    }

    let step = up_to_step.min(total_iterations);
    let round = step / 8;
    let mut wall_seconds = 4.0 + step as f64 * 6.0;
    let remaining = total_iterations.saturating_sub(step);
    let eta_seconds = if finished_eval {
        0.0
    } else if remaining == 0 {
        18.0
    } else {
        remaining as f64 * 6.0
    };
    let latest_eps = history
        .last()
        .and_then(|p| p["episodes_per_sec"].as_f64())
        .unwrap_or(248.0);
    let gpu_hours_used =
        ((0.02 + 1.88 * (step as f64 / total_iterations as f64)) * 100.0).round() / 100.0;

    if finished_eval {
        wall_seconds += 18.0;
        events.push(json!({
            "at": rfc3339_offset(8, 2, wall_seconds.round() as u64),
            "elapsed_seconds": wall_seconds,
            "kind": "stage",
            "message": "Held-out eval: +100.0 ± 24.0 (64 scenarios)",
        }));
    } else if step == total_iterations {
        wall_seconds += 8.0;
        events.push(json!({
            "at": rfc3339_offset(8, 2, wall_seconds.round() as u64),
            "elapsed_seconds": wall_seconds,
            "kind": "stage",
            "message": "Evaluating on 64 held-out delivery days",
        }));
    }

    json!({
        "iteration": step,
        "total_iterations": total_iterations,
        "round": round,
        "total_rounds": total_rounds,
        "episodes": step * 1500,
        "steps": step * 30,
        "wall_seconds": wall_seconds,
        "episodes_per_sec": latest_eps,
        "eta_seconds": eta_seconds,
        "gpu_hours_used": gpu_hours_used,
        "cpu_hours_used": 0.0,
        "best": {
            "round": best_round,
            "step": best_step,
            "score": best_score,
            "difference": best_diff,
        },
        "history": history,
        "checkpoints": checkpoints,
        "events": events,
    })
}

fn model(
    id: &str,
    name: &str,
    run_id: &str,
    verdict: &str,
    seconds: f64,
    serving: &str,
    decisions: u64,
) -> Value {
    json!({
        "id": id, "name": name, "task_name": name, "run_id": run_id,
        "size_bytes": 1_482_133, "created_by": ME, "created_at": "2026-12-12T11:02:00Z",
        "training": {"seconds": seconds, "practice_episodes": 96_000, "steps": 1800, "gpu_hours": 1.7},
        "evaluation": {
            "verdict": verdict, "policy_score": -812.0, "baseline_score": -990.0, "difference": 178.0,
            "margin": 31.0, "scenarios": 64,
        },
        "input_schema": {"type": "object", "fields": {"store": "string", "product": "string", "on_hand": "integer", "day": "integer"}},
        "output_schema": {"type": "object", "fields": {"order_cases": "integer"}},
        "serving": {"status": serving, "since": null, "decisions": decisions, "last_decision_at": null},
    })
}

#[test]
#[ignore = "serves until stopped; start it by hand"]
fn serve_an_example_account() {
    let address =
        std::env::var("SPINE_EXAMPLE_ADDRESS").unwrap_or_else(|_| "127.0.0.1:8798".into());
    let server = MockServer::start_on(&address);
    {
        let mut state = server.state();
        state.user_email = ME.into();
        state.org_name = "Valecrest Foods".into();
        state.balance_micros = 240_000_000;
        state.key_name = "maya-macbook".into();
        state.tasks = vec![
            task(
                "task-3b2e", "Markdown pricing",
                "Choose when, and by how much, to discount food near its sell-by date.",
                "2026-12-11T15:20:00Z",
                vec![file("markdowns_2025.csv", "data", 9_830_400)],
            ),
            task(
                "task-9d70", "Delivery routing",
                "Give each van its stops so every store gets its order inside its window.",
                "2026-12-12T16:05:00Z",
                vec![file("deliveries_2025.csv", "data", 22_020_096), file("store_windows.xlsx", "data", 61_440)],
            ),
            task(
                "task-1a8f", "Daily stock orders",
                "Order fresh stock for each store every morning: full shelves, less food thrown away.",
                "2026-12-12T08:40:00Z",
                vec![
                    file("sales_2025.csv", "data", 48_234_496),
                    file("deliveries.xlsx", "data", 1_153_433),
                    file("ordering_rules.md", "knowledge", 7_168),
                ],
            ),
        ];
        let mut stock_run = run(
            "run-52d0",
            "task-1a8f",
            "Daily stock orders",
            "succeeded",
            "done",
            100,
            "Done. On 64 days it never trained on, it throws away 18% less food than the current order rules, with no more empty shelves.",
            "2026-12-12T09:14:00Z",
        );
        stock_run["result"] = json!({
            "verdict": "better", "policy_score": -812.0, "baseline_score": -990.0,
            "difference": 178.0, "margin": 31.0, "scenarios": 64, "gpu_hours": 1.7,
        });
        stock_run["stages"] = json!([
            {"stage": "queued", "at": "2026-12-12T09:14:00Z"},
            {"stage": "planning", "at": "2026-12-12T09:14:08Z"},
            {"stage": "building", "at": "2026-12-12T09:14:35Z"},
            {"stage": "checking", "at": "2026-12-12T09:15:10Z"},
            {"stage": "training", "at": "2026-12-12T09:15:30Z"},
            {"stage": "evaluating", "at": "2026-12-12T10:24:00Z"},
            {"stage": "packaging", "at": "2026-12-12T10:25:15Z"},
            {"stage": "done", "at": "2026-12-12T10:25:52Z"},
        ]);
        stock_run["finished_at"] = json!("2026-12-12T10:25:52Z");

        let mut routing_run = run(
            "run-7c41",
            "task-9d70",
            "Delivery routing",
            "running",
            "training",
            41,
            "Training: 25% of the planned practice is done.",
            "2026-12-13T08:02:00Z",
        );
        routing_run["stages"] = json!([
            {"stage": "queued", "at": "2026-12-13T08:02:00Z"},
            {"stage": "planning", "at": "2026-12-13T08:02:01Z"},
            {"stage": "building", "at": "2026-12-13T08:02:02Z"},
            {"stage": "checking", "at": "2026-12-13T08:02:03Z"},
            {"stage": "training", "at": "2026-12-13T08:02:04Z"},
        ]);
        routing_run["metrics"] = routing_metrics(16, false);

        state.runs = vec![
            stock_run,
            run(
                "run-6e19",
                "task-3b2e",
                "Markdown pricing",
                "failed",
                "done",
                22,
                "The data has no price before the discount; add it and start again.",
                "2026-12-12T14:31:00Z",
            ),
            routing_run,
        ];
        state.models = vec![
            model(
                "model-routing-oct",
                "Delivery routing (October)",
                "run-3f88",
                "not_better",
                2_890.0,
                "off",
                0,
            ),
            model(
                "model-stock",
                "Daily stock orders",
                "run-52d0",
                "better",
                4_312.0,
                "on",
                1_284,
            ),
        ];
        state.serving_open = true;
        state.run_steps = [
            (
                "training",
                46,
                "Training: 38% of the planned practice is done.",
            ),
            (
                "training",
                58,
                "Training: 50% of the planned practice is done.",
            ),
            (
                "training",
                70,
                "Training: 63% of the planned practice is done.",
            ),
            (
                "training",
                78,
                "Training: 75% of the planned practice is done.",
            ),
            (
                "training",
                87,
                "Training: 88% of the planned practice is done.",
            ),
            (
                "evaluating",
                94,
                "Evaluating on 64 delivery days it never trained on.",
            ),
        ]
        .iter()
        .map(|(stage, progress, message)| (stage.to_string(), *progress, message.to_string()))
        .collect();
        state.run_metrics_steps = vec![
            routing_metrics(24, false),
            routing_metrics(32, false),
            routing_metrics(40, false),
            routing_metrics(48, false),
            routing_metrics(56, false),
            routing_metrics(64, false),
            routing_metrics(64, true),
        ];
        state.run_ends = (
            "succeeded".into(),
            "Done. On days it never trained on, the vans drive 11% fewer kilometres and every store gets its order in its window."
                .into(),
            json!({"verdict": "better", "policy_score": -812.0, "baseline_score": -912.0, "difference": 100.0,
                   "margin": 24.0, "scenarios": 64, "gpu_hours": 1.9}),
        );
    }
    println!("Serving an example account at {}", server.url);
    server.wait();
}
