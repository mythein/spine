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
        "progress": progress, "message": message, "max_gpu_hours": 4.0, "optimizer": "auto",
        "cancel_requested": false, "result": null, "stages": [], "created_via": "api_key",
        "created_by": ME, "created_at": created_at, "started_at": created_at,
        "finished_at": if over { json!(created_at) } else { json!(null) }, "updated_at": created_at,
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
        state.runs = vec![
            run("run-52d0", "task-1a8f", "Daily stock orders", "succeeded", "done", 100,
                "Done. On 64 days it never trained on, it throws away 18% less food than the current order rules, with no more empty shelves.",
                "2026-12-12T09:14:00Z"),
            run("run-6e19", "task-3b2e", "Markdown pricing", "failed", "done", 22,
                "The data has no price before the discount; add it and start again.",
                "2026-12-12T14:31:00Z"),
            run("run-7c41", "task-9d70", "Delivery routing", "running", "training", 41,
                "Training: 25% of the planned practice is done.",
                "2026-12-13T08:02:00Z"),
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
                58,
                "Training: 50% of the planned practice is done.",
            ),
            (
                "training",
                74,
                "Training: 75% of the planned practice is done.",
            ),
            (
                "training",
                87,
                "Training: all of the planned practice is done.",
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
