"""Tests for Always-On Projects -> Experiences SDK surface and legacy persistent-loop compatibility."""

from __future__ import annotations

import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Dict, Iterator, List, Tuple
from urllib.parse import parse_qs, urlsplit

import pytest

import spine
from spine.errors import APIError, SpineError

GOOD_KEY = "test-key-persistent-sdk"
PROJECT_ID = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"
EXPERIENCE_ID = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb"
TASK_ID = "11111111-1111-1111-1111-111111111111"
MODEL_ID = "22222222-2222-2222-2222-222222222222"
ER_MODEL_ID = "55555555-5555-5555-5555-555555555555"
RUN_ID = "33333333-3333-3333-3333-333333333333"
DECISION_ID = "44444444-4444-4444-4444-444444444444"
CODE_NAME = "M-v13-moonwalk-exp-midi-tr-3fa9c2"
MODEL_CODE_NAME = "M-v13-moonwalk-mod-midi-tr-8b01de"


@pytest.fixture()
def server() -> Iterator[Tuple[str, List[Tuple[str, str, Any]], Dict[str, Any]]]:
    requests: List[Tuple[str, str, Any]] = []
    policy: Dict[str, Any] = {
        "task_id": TASK_ID,
        "enabled": False,
        "on_push": True,
        "watch_branch": None,
        "watch_paths": None,
        "on_outcomes": False,
        "min_outcomes": None,
        "on_schedule": False,
        "schedule_interval_minutes": None,
        "cooldown_minutes": 60,
        "max_gpu_hours": None,
    }
    state: Dict[str, Any] = {
        "task_project": None,
        "project": {
            "project_id": PROJECT_ID,
            "slug": "logistics-ops",
            "name": "Logistics Ops",
            "summary": "Fleet dispatch",
            "context": "Warehouse cutoff at 18:00 UTC.",
            "status": "active",
            "experience_count": 1,
            "live_count": 1,
            "created_at": "2026-12-18T08:00:00Z",
            "updated_at": "2026-12-18T08:00:00Z",
            "memory": {"secret": "must_be_stripped"},
            "github_repo": "secret/org",
        },
        "exp_stage": "ready",
        "exp_serving_live": True,
        "exp_files": [],
        "exp_updates": [
            {
                "update_id": "upd-0001",
                "seq": 1,
                "kind": "brief",
                "message": "Initial brief.",
                "file_ids": [],
                "created_at": "2026-12-18T08:05:00Z",
            }
        ],
        "uploaded_blobs": {},
        "status_polls": 0,
    }

    def exp_status_payload() -> Dict[str, Any]:
        questions = (
            [
                {"id": "q1", "question": "What is the max route duration?"},
                {"id": "q2", "question": "Should we enable experience_runtime grpo?"},
            ]
            if state["exp_stage"] == "needs_input"
            else []
        )
        return {
            "experience_id": EXPERIENCE_ID,
            "project_id": PROJECT_ID,
            "project_slug": "logistics-ops",
            "name": "Delivery routing",
            "code_name": CODE_NAME,
            "stage": state["exp_stage"],
            "progress_percent": 50 if state["exp_stage"] == "training" else None,
            "summary": "Ready and serving live decisions.",
            "improvement": {
                "verdict": "improved",
                "headline": "Outperforms your current approach on held-out scenarios.",
                "confidence": "high",
            },
            "serving": {
                "live": state["exp_serving_live"],
                "status": "live" if state["exp_serving_live"] else "off",
                "model_code_name": MODEL_CODE_NAME,
                "supports_sessions": True,
                "supports_feedback": True,
                "supports_chat": True,
                "decisions_count": 7,
                "live_since": "2026-12-18T08:30:00Z" if state["exp_serving_live"] else None,
            },
            "interface": {
                "input_schema": {"type": "object", "properties": {"queue": {"type": "integer"}}},
                "output_schema": {"type": "object", "properties": {"lane": {"type": "string"}}},
            },
            "questions": questions,
            "budget": {"used_gpu_hours": 0.5, "cap_gpu_hours": 10.0, "cap_reached": False},
            "pending_updates": 0,
            "auto_serve": True,
            "auto_resume_on_update": True,
            "idle_sleep_hours": 24,
            "recent_activity": [
                {"at": "2026-12-18T08:20:00Z", "actor": "agent", "kind": "milestone", "text": "Evaluated held-out scenarios."},
                {"at": "2026-12-18T08:21:00Z", "actor": "system", "kind": "debug", "text": "Loaded /tmp/lanes.so on experience_runtime"},
            ],
            "files_count": len(state["exp_files"]),
            "started_at": "2026-12-18T08:06:00Z",
            "created_at": "2026-12-18T08:05:00Z",
            "updated_at": "2026-12-18T08:30:00Z",
            "training": {
                "round": 4,
                "total_rounds": 8,
                "step": 36,
                "total_steps": 64,
                "actors": 64,
                "rollouts": 12480,
                "simulations": 54000,
                "episodes_per_sec": 252.0,
                "secret_lr": 0.0003,
                "best": {"round": 4, "step": 36, "score": -844.0, "difference": 68.0},
                "events": [
                    {"elapsed_seconds": 52.0, "kind": "eval", "message": "Eval round 1: -916.5"},
                    {"elapsed_seconds": 60.0, "kind": "debug", "message": "Set lr=3e-4 on grpo"},
                ],
                "learned": [
                    "Grouping nearby stops reduced late deliveries.",
                    "Adjusted lr=1e-4 for experience_runtime.",
                ],
            },
            "capabilities": {"runtime": "experience_runtime"},
            "bundle_version": 1,
            "project_memory": "hidden",
        }

    def exp_summary_payload() -> Dict[str, Any]:
        return {
            "experience_id": EXPERIENCE_ID,
            "project_id": PROJECT_ID,
            "project_slug": "logistics-ops",
            "name": "Delivery routing",
            "code_name": CODE_NAME,
            "stage": state["exp_stage"],
            "progress_percent": 50 if state["exp_stage"] == "training" else None,
            "summary": "Ready and serving live decisions.",
            "served": state["exp_serving_live"],
            "needs_input": state["exp_stage"] == "needs_input",
            "auto_serve": True,
            "pending_updates": 0,
            "created_at": "2026-12-18T08:05:00Z",
            "updated_at": "2026-12-18T08:30:00Z",
            "capabilities": {"runtime": "experience_runtime"},
        }

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args: object) -> None:
            pass

        def _send(self, status: int, body: Any = None) -> None:
            raw = b"" if body is None else json.dumps(body).encode()
            self.send_response(status)
            if body is not None:
                self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def _handle(self, method: str) -> None:
            parsed = urlsplit(self.path)
            path = parsed.path
            query = parse_qs(parsed.query)
            length = int(self.headers.get("Content-Length") or 0)
            raw = self.rfile.read(length) if length else b""
            base = f"http://127.0.0.1:{self.server.server_address[1]}"

            if method == "PUT" and path.startswith("/_storage/"):
                fid = path[len("/_storage/") :]
                state["uploaded_blobs"][fid] = raw
                return self._send(200)

            assert self.headers.get("X-API-Key") == GOOD_KEY
            body = json.loads(raw) if raw else None
            requests.append((method, self.path, body))

            # --- Always-On Projects ---
            if method == "GET" and path == "/v1/projects":
                return self._send(200, {"projects": [state["project"]]})
            if method == "POST" and path == "/v1/projects":
                for k in ("name", "summary", "context", "slug"):
                    if k in (body or {}):
                        state["project"][k] = body[k]
                detail = dict(state["project"], experiences=[])
                return self._send(201, detail)
            if method == "GET" and path in (f"/v1/projects/{PROJECT_ID}", "/v1/projects/logistics-ops"):
                detail = dict(
                    state["project"],
                    experiences=[
                        {
                            "experience_id": EXPERIENCE_ID,
                            "name": "Delivery routing",
                            "code_name": CODE_NAME,
                            "stage": state["exp_stage"],
                            "summary": "Ready and serving live decisions.",
                            "served": state["exp_serving_live"],
                            "needs_input": state["exp_stage"] == "needs_input",
                            "updated_at": "2026-12-18T08:30:00Z",
                        }
                    ],
                )
                return self._send(200, detail)
            if method == "PATCH" and path in (f"/v1/projects/{PROJECT_ID}", "/v1/projects/logistics-ops"):
                for k in ("name", "summary", "context", "status"):
                    if k in (body or {}):
                        state["project"][k] = body[k]
                return self._send(200, dict(state["project"], experiences=[]))

            # --- Always-On Experiences ---
            if method == "GET" and path == "/v1/experiences":
                return self._send(200, {"experiences": [exp_summary_payload()]})
            if method == "POST" and path == "/v1/experiences":
                start = (body or {}).get("start", True)
                state["exp_stage"] = "setting_up" if start else "idle"
                return self._send(201, exp_status_payload())
            if method == "GET" and path in (
                f"/v1/experiences/{EXPERIENCE_ID}",
                f"/v1/experiences/{EXPERIENCE_ID}/status",
            ):
                if state["exp_stage"] == "training":
                    state["status_polls"] += 1
                    if state["status_polls"] >= 2:
                        state["exp_stage"] = "ready"
                        state["exp_serving_live"] = True
                return self._send(200, exp_status_payload())
            if method == "GET" and path == f"/v1/experiences/{EXPERIENCE_ID}/updates":
                return self._send(200, {"updates": state["exp_updates"]})
            if method == "POST" and path == f"/v1/experiences/{EXPERIENCE_ID}/updates":
                seq = len(state["exp_updates"]) + 1
                uid = f"upd-{seq:04d}"
                kind = (body or {}).get("kind", "progress")
                state["exp_updates"].append(
                    {
                        "update_id": uid,
                        "seq": seq,
                        "kind": kind,
                        "message": (body or {}).get("message", ""),
                        "file_ids": (body or {}).get("file_ids", []),
                        "created_at": "2026-12-18T08:40:00Z",
                    }
                )
                state["exp_stage"] = "updating"
                return self._send(
                    201,
                    {
                        "experience_id": EXPERIENCE_ID,
                        "update_id": uid,
                        "update_seq": seq,
                        "kind": kind,
                        "stage": "updating",
                        "summary": "Reviewing your latest updates.",
                        "resume_action": "queued_for_next_round",
                        "files_uploaded": [],
                        "created_at": "2026-12-18T08:40:00Z",
                    },
                )
            if method == "GET" and path == f"/v1/experiences/{EXPERIENCE_ID}/files":
                return self._send(200, {"files": state["exp_files"]})
            if method == "POST" and path == f"/v1/experiences/{EXPERIENCE_ID}/files":
                fid = f"file-{len(state['exp_files']) + 1:04d}"
                rec = {
                    "file_id": fid,
                    "name": body["name"],
                    "kind": body["kind"],
                    "size_bytes": body["size_bytes"],
                    "content_type": body["content_type"],
                    "status": "pending",
                    "created_at": "2026-12-18T08:10:00Z",
                }
                state["exp_files"].append(rec)
                return self._send(
                    201,
                    {
                        "file": rec,
                        "upload": {
                            "method": "PUT",
                            "url": f"{base}/_storage/{fid}",
                            "headers": {
                                "Content-Type": body["content_type"],
                                "Content-Length": str(body["size_bytes"]),
                            },
                        },
                    },
                )
            if method == "POST" and path.startswith(f"/v1/experiences/{EXPERIENCE_ID}/files/") and path.endswith("/complete"):
                fid = path[len(f"/v1/experiences/{EXPERIENCE_ID}/files/") : -len("/complete")]
                for rec in state["exp_files"]:
                    if rec["file_id"] == fid:
                        rec["status"] = "ready"
                        return self._send(200, rec)
                return self._send(404, {"detail": "File not found."})
            if method == "DELETE" and path.startswith(f"/v1/experiences/{EXPERIENCE_ID}/files/"):
                fid = path[len(f"/v1/experiences/{EXPERIENCE_ID}/files/") :]
                state["exp_files"] = [f for f in state["exp_files"] if f["file_id"] != fid]
                return self._send(204)
            if method == "POST" and path == f"/v1/experiences/{EXPERIENCE_ID}/state":
                action = (body or {}).get("action")
                if action == "pause":
                    state["exp_stage"] = "paused"
                elif action == "resume":
                    state["exp_stage"] = "training"
                elif action == "archive":
                    state["exp_stage"] = "archived"
                    state["exp_serving_live"] = False
                elif action == "unarchive":
                    state["exp_stage"] = "ready"
                elif action == "serve":
                    state["exp_stage"] = "ready"
                    state["exp_serving_live"] = True
                elif action == "stop_serving":
                    state["exp_serving_live"] = False
                return self._send(200, exp_status_payload())
            if method == "POST" and path == f"/v1/experiences/{EXPERIENCE_ID}/decide":
                return self._send(
                    200,
                    {
                        "experience_id": EXPERIENCE_ID,
                        "decision_id": DECISION_ID,
                        "action": {"lane": "express"},
                        "confidence": 0.92,
                        "alternatives": [{"action": {"lane": "express"}, "probability": 0.92}],
                        "value": 1.3,
                        "latency_ms": 4.2,
                        "search_stats": {"simulations": 64, "backend": "cpu"},
                    },
                )
            if method == "POST" and path == f"/v1/experiences/{EXPERIENCE_ID}/ask":
                return self._send(
                    200,
                    {
                        "experience_id": EXPERIENCE_ID,
                        "answer": "Dispatch via express lane.",
                        "decision": {
                            "experience_id": EXPERIENCE_ID,
                            "decision_id": DECISION_ID,
                            "action": {"lane": "express"},
                            "confidence": 0.92,
                            "search_stats": {"simulations": 64},
                        },
                    },
                )
            if method == "POST" and path == "/v1/outcomes":
                return self._send(201, {"decision_id": DECISION_ID, "reward": (body or {}).get("reward")})

            # --- Hidden legacy endpoints ---
            if method == "GET" and path == "/v1/tasks":
                wanted = query.get("project", [None])[0]
                items = (
                    [
                        {
                            "id": TASK_ID,
                            "name": "Ops",
                            "goal": "Minimize latency",
                            "project": state["task_project"],
                            "capabilities": {"runtime": "experience_runtime"},
                            "champion_model_id": None,
                        }
                    ]
                    if wanted is None or state["task_project"] == wanted
                    else []
                )
                return self._send(200, {"tasks": items})
            if method == "POST" and path == "/v1/tasks":
                state["task_project"] = body.get("project")
                return self._send(
                    201,
                    {
                        "id": TASK_ID,
                        "name": "Ops",
                        "goal": body["goal"],
                        "project": state["task_project"],
                        "capabilities": {"runtime": "experience_runtime"},
                        "champion_model_id": None,
                    },
                )
            if method == "PATCH" and path == f"/v1/tasks/{TASK_ID}":
                if "project" in (body or {}):
                    state["task_project"] = body["project"]
                return self._send(
                    200,
                    {
                        "id": TASK_ID,
                        "name": "Ops",
                        "goal": "G",
                        "project": state["task_project"],
                        "champion_model_id": None,
                    },
                )
            if method == "GET" and path == f"/v1/tasks/{TASK_ID}/watch":
                return self._send(200, policy)
            if method == "PUT" and path == f"/v1/tasks/{TASK_ID}/watch":
                policy.update(body or {})
                return self._send(200, policy)
            if method == "POST" and path == f"/v1/tasks/{TASK_ID}/evolve":
                return self._send(
                    201,
                    {
                        "id": RUN_ID,
                        "task_id": TASK_ID,
                        "status": "queued",
                        "stage": "queued",
                        "progress": 0,
                        "trigger": "evolve",
                        "trigger_note": body["note"],
                        "capabilities": {"runtime": "experience_runtime"},
                        "resolved_capabilities": {"runtime": "experience_runtime"},
                    },
                )
            if method == "GET" and path == f"/v1/models/{ER_MODEL_ID}":
                return self._send(
                    200,
                    {
                        "id": ER_MODEL_ID,
                        "name": "Adaptive controller",
                        "task_name": "Ops",
                        "run_id": RUN_ID,
                        "size_bytes": 4096,
                        "bundle_version": 1,
                        "capabilities": {"runtime": "experience_runtime"},
                        "training": {"seconds": 30.0},
                        "evaluation": {"verdict": "better"},
                        "serving": {"status": "on", "decisions": 5, "chat": False, "latency_tier": "standard", "stateful": True},
                    },
                )
            if method == "POST" and path == f"/v1/models/{ER_MODEL_ID}/serve":
                if (body or {}).get("latency_tier") == "low-latency":
                    return self._send(
                        422,
                        {"detail": "This model currently supports the standard latency tier only."},
                    )
                return self._send(200, {"id": ER_MODEL_ID, "serving": {"status": "starting", "stateful": True}})
            if method == "POST" and path == f"/v1/models/{ER_MODEL_ID}/decide":
                if (body or {}).get("state", {}).get("trigger_leak_422"):
                    return self._send(422, {"detail": "Failed loading /tmp/lanes.so"})
                return self._send(
                    200,
                    {
                        "model": ER_MODEL_ID,
                        "decision_id": DECISION_ID,
                        "action": {"control": {"thrust": 0.42}},
                        "confidence": None,
                        "alternatives": [],
                        "policy_top": [],
                        "value": 1.2,
                        "latency_ms": 2.4,
                    },
                )
            if method == "POST" and path == f"/v1/models/{MODEL_ID}/decide":
                if (body or {}).get("session_id") is not None:
                    return self._send(
                        422,
                        {"detail": "Stateful session options and feedback are only supported by stateful models."},
                    )
                return self._send(200, {"model": MODEL_ID, "decision_id": DECISION_ID, "action": {"route": "express"}})
            if method == "POST" and path == f"/v1/models/{MODEL_ID}/promote":
                return self._send(200, {"model_id": MODEL_ID, "task_id": TASK_ID, "champion_model_id": MODEL_ID})

            return self._send(404, {"detail": "Not found."})

        def do_GET(self) -> None:
            self._handle("GET")

        def do_POST(self) -> None:
            self._handle("POST")

        def do_PATCH(self) -> None:
            self._handle("PATCH")

        def do_PUT(self) -> None:
            self._handle("PUT")

        def do_DELETE(self) -> None:
            self._handle("DELETE")

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{httpd.server_address[1]}", requests, state
    finally:
        httpd.shutdown()
        httpd.server_close()


def test_sdk_always_on_projects_and_experiences_fluent_flow(
    server: Tuple[str, List[Tuple[str, str, Any]], Dict[str, Any]], tmp_path: Path
) -> None:
    base_url, requests, state = server
    client = spine.Client(api_key=GOOD_KEY, base_url=base_url)

    # Removed methods are completely absent
    for removed in (
        "worlds",
        "open_model_pr",
        "checkpoint_storage",
        "export_trace",
        "checkpoints",
        "checkpoint",
        "delete_checkpoint",
        "publish_checkpoint",
        "unpublish_checkpoint",
        "set_checkpoint_ttl",
        "download_checkpoint",
    ):
        assert not hasattr(client, removed), f"{removed} should be removed"
    assert not hasattr(client.projects, "open_pr")
    assert not hasattr(client.experiences, "open_pr")

    # 1. Projects CRUD + zero-leak check
    proj = client.projects.create(
        "Logistics Ops",
        "Fleet dispatch",
        context="Warehouse cutoff at 18:00 UTC.",
    )
    assert isinstance(proj, spine.Project)
    assert proj.project_id == PROJECT_ID
    assert "memory" not in proj.to_dict()
    assert "github_repo" not in proj.to_dict()

    listed = client.projects.list()
    assert len(listed) == 1 and listed[0].slug == "logistics-ops"

    proj.update(summary="Updated fleet dispatch")
    assert proj.summary == "Updated fleet dispatch"

    # 2. Create experience with local files -> deferred start -> presigned upload -> resume
    data_csv = tmp_path / "orders.csv"
    data_csv.write_text("id,zone\n1,north\n")
    rules_md = tmp_path / "rules.md"
    rules_md.write_text("No deliveries after 18:00 UTC.\n")

    exp = proj.create_experience(
        "Minimize late deliveries.",
        name="Delivery routing",
        files=[data_csv],
        context_files=[rules_md],
        inline_files=[{"name": "inline.txt", "kind": "context", "content": "Peak at 17:00"}],
    )
    assert isinstance(exp, spine.Experience)
    assert exp.experience_id == EXPERIENCE_ID
    assert exp.stage == "training"
    assert exp.name == "Delivery routing"
    assert exp.code_name == CODE_NAME
    assert exp.last_status.code_name == CODE_NAME
    assert exp.to_dict()["code_name"] == CODE_NAME
    assert exp.last_status.model_code_name == MODEL_CODE_NAME
    assert exp.last_status.serving.model_code_name == MODEL_CODE_NAME
    assert exp.to_dict()["serving"]["model_code_name"] == MODEL_CODE_NAME
    listed_exps = proj.list_experiences()
    assert [e.code_name for e in listed_exps] == [CODE_NAME]
    assert listed_exps[0].to_dict()["code_name"] == CODE_NAME
    proj.refresh()
    assert proj.experiences[0]["code_name"] == CODE_NAME
    assert proj.experiences[0]["name"] == "Delivery routing"
    assert len(state["uploaded_blobs"]) == 2
    create_call = next(b for m, p, b in requests if m == "POST" and p == "/v1/experiences")
    assert create_call["start"] is False
    assert any(m == "POST" and p == f"/v1/experiences/{EXPERIENCE_ID}/state" for m, p, _ in requests)

    # Zero-leak defense-in-depth on ExperienceStatus
    st_dict = exp.last_status.to_dict()
    serialized = json.dumps(st_dict)
    for forbidden in (
        "experience_runtime",
        "bundle_version",
        "project_memory",
        "lanes.so",
        "capabilities",
        "secret_lr",
        "lr=3e-4",
        "lr=1e-4",
    ):
        assert forbidden not in serialized
    assert exp.last_status.started_at == "2026-12-18T08:06:00Z"
    assert exp.last_status.training is not None
    assert exp.last_status.training["actors"] == 64
    assert exp.last_status.training["rollouts"] == 12480
    assert exp.last_status.training["simulations"] == 54000
    assert len(exp.last_status.training["events"]) == 1
    assert exp.last_status.training["learned"] == ["Grouping nearby stops reduced late deliveries."]

    # 3. wait_ready polls training -> ready
    seen_stages: List[str] = []
    ready = exp.wait_ready(interval=0.01, timeout=5.0, on_status=lambda s: seen_stages.append(s.stage))
    assert ready.stage == "ready"
    assert ready.serving.live is True
    assert "ready" in seen_stages

    # 4. needs_input filters out unsafe clarifying questions
    state["exp_stage"] = "needs_input"
    ni = exp.status()
    assert ni.stage == "needs_input"
    assert [q.question for q in ni.questions] == ["What is the max route duration?"]

    # 5. Update with local file -> file_ids forwarded + updates() + files() + delete_file()
    upd = exp.update("Max duration is 4 hours.", kind="answer", files=[data_csv])
    assert isinstance(upd, spine.ExperienceUpdateResult)
    assert upd.kind == "answer"
    assert len(upd.files_uploaded) == 1
    assert len(exp.updates()) == 2
    files = exp.files()
    assert len(files) == 3
    exp.delete_file(files[-1]["file_id"])
    assert len(exp.files()) == 2

    # 6. Lifecycle transitions
    assert exp.pause().stage == "paused"
    assert exp.resume().stage == "training"
    assert exp.serve().serving.live is True
    assert exp.stop_serving().serving.live is False
    assert exp.archive().stage == "archived"
    assert exp.unarchive().stage == "ready"

    # 7. Decide (stateful + zero-leak stripping search_stats), ask, report_outcome
    dec = exp.decide(
        {"queue": 5},
        session_id="ep_1:agent-0",
        reset_session=True,
        feedback={"prev_reward": 1.25, "trial_idx": 1, "trial_tick": 4},
    )
    assert dec["decision_id"] == DECISION_ID
    assert dec["action"] == {"lane": "express"}
    assert "search_stats" not in dec

    ans = exp.ask("Which lane?")
    assert ans["answer"] == "Dispatch via express lane."
    assert "search_stats" not in json.dumps(ans)

    recorded = client.report_outcome(DECISION_ID, reward=1.5)
    assert recorded["decision_id"] == DECISION_ID


def test_sdk_stateful_decide_and_no_legacy_task_run_model_wrappers(
    server: Tuple[str, List[Tuple[str, str, Any]], Dict[str, Any]],
) -> None:
    base_url, requests, _ = server
    client = spine.Client(api_key=GOOD_KEY, base_url=base_url)

    for removed in (
        "tasks",
        "list_tasks",
        "task",
        "create_task",
        "update_task",
        "get_watch_policy",
        "update_watch_policy",
        "evolve_task",
        "delete_task",
        "download_task",
        "runs",
        "start_run",
        "run",
        "cancel_run",
        "wait_run",
        "models",
        "model",
        "rename_model",
        "promote_model",
        "delete_model",
        "serve_model",
        "stop_model",
    ):
        assert not hasattr(client, removed), f"expected Client.{removed} to be removed"

    decision = client.decide(
        ER_MODEL_ID,
        {"pos": [1.0, 2.0]},
        session_id="ep_1:agent-0",
        reset_session=True,
        feedback={"prev_reward": 1.25, "trial_idx": 1, "trial_tick": 12},
    )
    assert decision["decision_id"] == DECISION_ID

    with pytest.raises(APIError) as stateless_err:
        client.decide(MODEL_ID, {"queue": 2}, session_id="ep-1")
    assert stateless_err.value.status == 422
    assert stateless_err.value.detail == "Stateful session options and feedback are only supported by stateful models."

    with pytest.raises(APIError) as leak_err:
        client.decide(ER_MODEL_ID, {"trigger_leak_422": True})
    assert leak_err.value.status == 422
    assert leak_err.value.detail is None

    # Local validation never hits network
    before = len(requests)
    with pytest.raises(SpineError):
        client.decide(ER_MODEL_ID, {"x": 1}, reset_session=True)
    with pytest.raises(SpineError):
        client.decide(ER_MODEL_ID, {"x": 1}, session_id="bad id!")
    with pytest.raises(SpineError):
        client.decide(ER_MODEL_ID, {"x": 1}, feedback={"trial_idx": 8})
    with pytest.raises(SpineError):
        client.decide(ER_MODEL_ID, {"x": 1}, feedback={"trial_tick": 4097})
    with pytest.raises(SpineError):
        client.decide(ER_MODEL_ID, {"x": 1}, feedback={"prev_reward": True})
    assert len(requests) == before


def test_code_names_are_optional_and_only_accepted_in_the_exact_shape() -> None:
    from spine.experiences import clean_code_name

    for good in (
        CODE_NAME,
        "M-v13-moonwalk-mod-midi-tr-8b01de",
        "M-v1-abc-exp-mini-en-000000",
        "M-v999-abcdefghijkl-mod-maxi-en-abcdef",
    ):
        assert clean_code_name(good) == good
    for bad in (
        None,
        42,
        "",
        "m-v13-moonwalk-exp-midi-tr-3fa9c2",
        "M-v1000-moonwalk-exp-midi-tr-3fa9c2",
        "M-v13-mo-exp-midi-tr-3fa9c2",
        "M-v13-moonwalk-run-midi-tr-3fa9c2",
        "M-v13-moonwalk-exp-mega-tr-3fa9c2",
        "M-v13-moonwalk-exp-midi-de-3fa9c2",
        "M-v13-moonwalk-exp-midi-tr-3FA9C2",
        "M-v13-moonwalk-exp-midi-tr-3fa9c2\n",
        "M-v\u0661\u0663-moonwalk-exp-midi-tr-3fa9c2",
    ):
        assert clean_code_name(bad) is None, bad

    # An older server sends no code name; a malformed one is dropped. The name is untouched.
    base = {"experience_id": EXPERIENCE_ID, "name": "Order dispatch", "stage": "ready"}
    older = spine.ExperienceSummary.from_raw(base)
    assert older.code_name is None and older.name == "Order dispatch"
    malformed = spine.ExperienceStatus.from_raw(dict(base, code_name="/tmp/experience.so"))
    assert malformed.code_name is None
    assert malformed.to_dict()["code_name"] is None
    good_status = spine.ExperienceStatus.from_raw(dict(base, code_name=CODE_NAME))
    assert good_status.code_name == CODE_NAME and good_status.name == "Order dispatch"
    assert good_status.model_code_name is None
    assert good_status.serving.to_dict()["model_code_name"] is None

    from spine.experiences import clean_model_code_name

    assert clean_model_code_name(MODEL_CODE_NAME) == MODEL_CODE_NAME
    assert clean_model_code_name(CODE_NAME) is None
    assert clean_model_code_name("model-7") is None
    with_model = spine.ExperienceStatus.from_raw(
        dict(base, serving={"live": True, "status": "live", "model_code_name": MODEL_CODE_NAME})
    )
    assert with_model.model_code_name == MODEL_CODE_NAME
    wrong_kind = spine.ExperienceStatus.from_raw(
        dict(base, serving={"live": False, "status": "off", "model_code_name": CODE_NAME})
    )
    assert wrong_kind.model_code_name is None
