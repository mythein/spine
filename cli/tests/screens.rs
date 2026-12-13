//! A test server holding an example account, for trying the full-screen interface by hand.
//! It is not part of the suite: start it with
//!
//!     cargo test -p spine-cli --test screens -- --ignored --nocapture
//!
//! and, in another terminal, open the interface against it:
//!
//!     SPINE_BASE_URL=http://127.0.0.1:8798 SPINE_API_KEY=mock-key-alpha-0000 cargo run -p spine-cli
//!
//! Leave out SPINE_API_KEY (and point SPINE_CREDENTIALS_FILE at an empty folder) to see the
//! sign-in screen; the test server's key is mock-key-alpha-0000. Nothing reaches Spine.

mod support;

use serde_json::{json, Value};
use support::mock::MockServer;

fn task(id: &str, name: &str, goal: &str) -> Value {
    json!({
        "id": id, "name": name, "goal": goal, "created_via": "console",
        "created_by": "ada@example.com", "files": [],
    })
}

fn run(
    id: &str,
    task_id: &str,
    task_name: &str,
    status: &str,
    progress: u64,
    message: &str,
) -> Value {
    let over = status != "queued" && status != "running";
    json!({
        "id": id, "task_id": task_id, "task_name": task_name, "status": status,
        "stage": if over { "done" } else { "queued" }, "progress": progress, "message": message,
        "max_gpu_hours": 2.0, "optimizer": "auto", "cancel_requested": false,
        "result": null, "stages": [], "created_via": "api_key", "created_by": "ada@example.com",
        "created_at": "2026-12-12T09:00:00Z", "started_at": "2026-12-12T09:00:05Z",
        "finished_at": if over { json!("2026-12-12T09:40:00Z") } else { json!(null) },
        "updated_at": "2026-12-12T09:40:00Z",
    })
}

fn model(id: &str, name: &str, run_id: &str, serving: &str) -> Value {
    json!({
        "id": id, "name": name, "task_name": name, "run_id": run_id,
        "size_bytes": 482_133, "created_by": "ada@example.com", "created_at": "2026-12-12T09:40:00Z",
        "training": {"seconds": 2380.0, "practice_episodes": 64000, "steps": 1200, "gpu_hours": 0.66},
        "evaluation": {
            "verdict": "better", "policy_score": -4.285, "baseline_score": -5.995, "difference": 1.71,
            "margin": 0.27, "scenarios": 64,
        },
        "input_schema": {"type": "object", "fields": {"stock": "integer", "day": "integer"}},
        "output_schema": {"type": "object", "fields": {"order_cases": "integer"}},
        "serving": {"status": serving, "since": null, "decisions": 12, "last_decision_at": null},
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
        state.tasks = vec![
            task(
                "task-dispatch",
                "Order dispatch",
                "Assign each order to a vehicle.",
            ),
            task(
                "task-stock",
                "Stock orders",
                "Decide how many cases to order each day.",
            ),
            task(
                "task-triage",
                "Ticket triage",
                "Route each support ticket to a team.",
            ),
        ];
        state.runs = vec![
            run(
                "run-1",
                "task-stock",
                "Stock orders",
                "succeeded",
                100,
                "Done. On scenarios it never trained on, the model beats the current method.",
            ),
            run(
                "run-2",
                "task-triage",
                "Ticket triage",
                "failed",
                34,
                "The data has no column for the team a ticket went to.",
            ),
            run(
                "run-3",
                "task-dispatch",
                "Order dispatch",
                "queued",
                0,
                "Waiting to start.",
            ),
        ];
        state.models = vec![model("model-1", "Stock orders", "run-1", "serving")];
        state.serving_open = true;
        state.run_steps = [
            ("planning", 6, "Planning the training."),
            ("building", 14, "Preparing scenarios from the data."),
            ("checking", 22, "Validating the scenarios against the data."),
            (
                "training",
                41,
                "Training: 25% of the planned practice is done.",
            ),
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
                "evaluating",
                91,
                "Evaluating on scenarios the model never trained on.",
            ),
        ]
        .iter()
        .map(|(stage, progress, message)| (stage.to_string(), *progress, message.to_string()))
        .collect();
    }
    println!("Serving an example account at {}", server.url);
    server.wait();
}
