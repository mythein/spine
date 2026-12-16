"""Tasks and training runs, against a small HTTP server on this machine."""

from __future__ import annotations

import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Iterator
from urllib.parse import parse_qs, urlsplit

import pytest

import spine

GOOD_KEY = "test-key-not-a-real-secret"


class Platform:
    """Tasks, their stored bytes and runs, in memory."""

    def __init__(self) -> None:
        self.tasks: dict = {}
        self.objects: dict = {}
        self.runs: dict = {}
        self.keys_seen_by_storage: list = []
        self.requests: list = []
        self.uploads_fail = False
        self.unsafe_name = None
        self.training_open = True
        self.models: dict = {}
        self.serving_open = True
        # What a run is, read after read, until it ends.
        self.script = [("planning", 8), ("training", 60), ("evaluating", 92)]
        self.ends = ("succeeded", {"verdict": "better", "difference": 1.75})


@pytest.fixture()
def platform() -> Iterator[tuple]:
    state = Platform()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args: object) -> None:
            pass

        def send(self, status: int, body: object = None) -> None:
            raw = b"" if body is None else body if isinstance(body, bytes) else json.dumps(body).encode()
            self.send_response(status)
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def handle_one(self, method: str) -> None:
            url = urlsplit(self.path)
            parts = [p for p in url.path.split("/") if p]
            length = int(self.headers.get("Content-Length") or 0)
            raw = self.rfile.read(length) if length else b""
            base = f"http://127.0.0.1:{self.server.server_address[1]}"
            if parts[0] == "storage":
                state.keys_seen_by_storage.append(self.headers.get("X-API-Key"))
                if method == "PUT":
                    if state.uploads_fail:
                        return self.send(403, b"expired")
                    state.objects[parts[1]] = (raw, self.headers.get("Content-Type"))
                    return self.send(200)
                return self.send(200, state.objects[parts[1]][0])
            if self.headers.get("X-API-Key") != GOOD_KEY:
                return self.send(401, {"detail": "Sign in to Mythein or present a valid API key."})
            body = json.loads(raw) if raw else None
            state.requests.append((method, url.path, body))
            if parts == ["v1", "worlds"]:
                return self.send(200, {"worlds": [
                    {"id": "city", "name": "City", "description": "Deliver parcels.", "device": "hidden"},
                    {"id": "bad", "name": "Skip", "description": "/tmp/experience.cpp"},
                ], "algorithm": "hidden"})
            if parts[:2] == ["v1", "tasks"]:
                return self.tasks(method, parts[2:], body, base)
            if parts[:3] == ["v1", "chat", "completions"]:
                model = state.models.get(body.get("model"))
                if model is None:
                    return self.send(404, {"detail": "The model does not exist or you do not have access to it."})
                if model["serving"]["status"] != "on":
                    return self.send(409, {"detail": "The model is not being served. Start serving it first."})
                return self.send(200, {"object": "chat.completion", "model": model["id"], "choices": [
                    {"index": 0, "finish_reason": "stop", "message": {"role": "assistant", "content": "Order 3 cases."}}],
                    "decision": {"action": {"order_cases": 3}, "confidence": 0.82}})
            if parts[:2] == ["v1", "outcomes"]:
                if body.get("decision_id") != "d-1":
                    return self.send(404, {"detail": "Decision not found."})
                return self.send(201, {"decision_id": "d-1", "model": "model-1", "reward": body.get("reward"),
                                       "outcome": body.get("outcome"), "recorded_at": "2026-12-12T10:00:00Z"})
            if parts[:2] == ["v1", "models"]:
                return self.models(method, parts[2:], body)
            if parts[:2] == ["v1", "runs"]:
                return self.runs(method, parts[2:], body, parse_qs(url.query))
            self.send(404, {"detail": "Not Found"})

        def tasks(self, method, rest, body, base) -> None:
            if not rest:
                if method == "GET":
                    return self.send(200, {"tasks": list(state.tasks.values())})
                task = {"id": f"task-{len(state.tasks) + 1}", "name": body.get("name") or body.get("goal") or body["prompt"],
                        "success": None, "current_method": None, "constraints": None,
                        "instructions": None, "created_via": "api_key", "files": [], **body}
                if "prompt" in task:
                    task["goal"] = task.pop("prompt")
                    task["precision"] = "hidden"
                state.tasks[task["id"]] = task
                return self.send(201, task)
            task = state.tasks.get(rest[0])
            if task is None:
                return self.send(404, {"detail": "Task not found."})
            if len(rest) == 1:
                if method == "DELETE":
                    del state.tasks[rest[0]]
                    return self.send(204)
                if method == "PATCH":
                    task.update({k: (v or None) for k, v in body.items()})
                return self.send(200, task)
            if len(rest) == 2 and method == "POST":
                record = {"id": f"file-{len(state.objects) + len(task['files']) + 1}", "status": "pending",
                          **body, "name": state.unsafe_name or body["name"]}
                task["files"].append(record)
                return self.send(201, {"file": record, "upload": {
                    "method": "PUT", "url": f"{base}/storage/{record['id']}",
                    "headers": {"Content-Type": body["content_type"], "Content-Length": str(body["size_bytes"])}}})
            record = next((f for f in task["files"] if f["id"] == rest[2]), None)
            if record is None:
                return self.send(404, {"detail": "File not found."})
            if method == "DELETE":
                task["files"].remove(record)
                return self.send(204)
            if rest[3:] == ["complete"]:
                if record["id"] not in state.objects:
                    return self.send(409, {"detail": "The file has not arrived."})
                record["status"] = "ready"
                return self.send(200, record)
            return self.send(200, {"url": f"{base}/storage/{record['id']}", "expires_at": "2026-12-11T10:05:00Z"})

        def models(self, method, rest, body) -> None:
            if not rest:
                return self.send(200, {"models": list(state.models.values()), "serving_open": state.serving_open})
            model = state.models.get(rest[0])
            if model is None:
                return self.send(404, {"detail": "Model not found."})
            action = rest[1] if len(rest) > 1 else None
            if method == "DELETE":
                del state.models[rest[0]]
                return self.send(204)
            if method == "PATCH":
                model["name"] = body["name"]
            elif action == "serve":
                if not state.serving_open:
                    return self.send(403, {"detail": "Serving is not open yet."})
                model["serving"]["status"] = "on"
            elif action == "stop":
                model["serving"]["status"] = "off"
            elif action == "decide":
                if model["serving"]["status"] != "on":
                    return self.send(409, {"detail": "The model is not being served. Start serving it first."})
                top = [{"action": {"order_cases": 3}, "probability": 0.82}]
                answer = {"model": model["id"], "decision_id": "d-1", "action": {"order_cases": 3},
                          "confidence": 0.82, "value": -1.4, "alternatives": top, "policy_top": top,
                          "latency_ms": 0.1 if body.get("effort") == "fast" else 12.4,
                          "mode": "live", "internal_extra": True}
                if "taken" in body:
                    answer["agrees_with_taken"] = body["taken"] == answer["action"]
                return self.send(200, answer)
            return self.send(200, model)

        def runs(self, method, rest, body, query) -> None:
            if not rest and method == "GET":
                wanted = query.get("task_id", [None])[0]
                runs = [r for r in state.runs.values() if wanted in (None, r["task_id"])]
                return self.send(200, {"runs": runs, "training_open": state.training_open})
            if not rest:
                if not state.training_open:
                    return self.send(403, {"detail": "Training is not open yet."})
                run = {"id": f"run-{len(state.runs) + 1}", "task_id": body["task_id"], "status": "queued",
                       "stage": "queued", "progress": 0, "message": "Waiting to start.", "result": None,
                       "max_gpu_hours": float(body["max_gpu_hours"]), "reads": 0}
                if "world_id" in body:
                    run.update(world_id=body["world_id"], optimizer="hidden", message="Loading lanes.so")
                state.runs[run["id"]] = run
                return self.send(201, run)
            run = state.runs.get(rest[0])
            if run is None:
                return self.send(404, {"detail": "Run not found."})
            if rest[1:] == ["cancel"]:
                run.update(status="cancelled", stage="done", message="Cancelled before it started.")
            elif run["status"] in ("queued", "running"):
                if run["reads"] < len(state.script):
                    stage, progress = state.script[run["reads"]]
                    run.update(status="running", stage=stage, progress=progress, message=stage.capitalize() + ".")
                else:
                    run.update(status=state.ends[0], stage="done", result=state.ends[1], message="Done.",
                               progress=100 if state.ends[0] == "succeeded" else run["progress"])
                run["reads"] += 1
            self.send(200, run)

        def do_GET(self) -> None:
            self.handle_one("GET")

        def do_POST(self) -> None:
            self.handle_one("POST")

        def do_PUT(self) -> None:
            self.handle_one("PUT")

        def do_PATCH(self) -> None:
            self.handle_one("PATCH")

        def do_DELETE(self) -> None:
            self.handle_one("DELETE")

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    client = spine.Client(GOOD_KEY, base_url=f"http://127.0.0.1:{server.server_address[1]}")
    yield client, state
    server.shutdown()
    server.server_close()


def test_a_task_is_created_with_its_files_and_comes_back_as_a_folder(platform, tmp_path) -> None:
    client, state = platform
    orders = tmp_path / "orders 2026.csv"
    orders.write_bytes(b"id,zone\n1,4\n")
    notes = tmp_path / "how we work.md"
    notes.write_text("Nearest vehicle first.\n")
    task = client.create_task(
        "Assign orders to vehicles", current_method="Nearest vehicle", instructions="Keep it simple.",
        data=[orders], knowledge=[str(notes)],
    )  # fmt: skip
    assert [(f["kind"], f["name"], f["status"]) for f in task["files"]] == [
        ("data", "orders 2026.csv", "ready"), ("knowledge", "how we work.md", "ready"),
    ]  # fmt: skip
    stored = dict(state.objects.values())
    assert stored[b"id,zone\n1,4\n"] == "text/csv" and stored[b"Nearest vehicle first.\n"] == "text/markdown"
    assert state.keys_seen_by_storage == [None, None]  # the key never goes to storage
    assert [t["id"] for t in client.tasks()] == [task["id"]]
    assert client.update_task(task["id"], success="Lower delay", instructions="")["instructions"] is None
    with pytest.raises(spine.SpineError, match="no colour"):
        client.update_task(task["id"], colour="red")

    folder = client.download_task(task["id"], tmp_path / "ws")
    described = json.loads((tmp_path / "ws" / "task.json").read_text())
    assert described["goal"] == "Assign orders to vehicles" and described["success"] == "Lower delay"
    assert described["data"] == ["data/orders 2026.csv"] and described["knowledge"] == ["knowledge/how we work.md"]
    assert "instructions" not in described and described["source"]["task_id"] == task["id"]
    assert (tmp_path / "ws" / "data" / "orders 2026.csv").read_bytes() == b"id,zone\n1,4\n"
    assert folder == str(tmp_path / "ws") and state.keys_seen_by_storage == [None] * 4
    with pytest.raises(spine.SpineError, match="not empty"):
        client.download_task(task["id"], tmp_path / "ws")
    client.download_task(task["id"], tmp_path / "ws", overwrite=True)

    client.delete_file(task["id"], task["files"][0]["id"])
    assert len(client.task(task["id"])["files"]) == 1
    client.delete_task(task["id"])
    with pytest.raises(spine.APIError, match="Task not found") as missing:
        client.task(task["id"])
    assert missing.value.status == 404


def test_files_are_checked_before_anything_is_made_and_a_failed_upload_leaves_nothing(platform, tmp_path) -> None:
    client, state = platform
    empty = tmp_path / "empty.csv"
    empty.write_bytes(b"")
    for bad in (tmp_path / "missing.csv", empty, tmp_path):
        with pytest.raises(spine.SpineError):
            client.create_task("goal", data=[bad])
    assert state.requests == []
    task = client.create_task("goal")
    good = tmp_path / "rows.jsonl"
    good.write_text("{}\n")
    state.uploads_fail = True
    with pytest.raises(spine.APIError, match="Could not upload rows.jsonl"):
        client.upload_file(task["id"], good)
    assert client.task(task["id"])["files"] == []  # the reservation was released
    state.uploads_fail = False
    state.unsafe_name = "../outside.csv"
    client.upload_file(task["id"], good, kind="knowledge")
    with pytest.raises(spine.SpineError, match="cannot be written here"):
        client.download_task(task["id"], tmp_path / "ws")
    assert not (tmp_path / "ws").exists() and not (tmp_path / "outside.csv").exists()


def test_a_run_is_started_and_followed_to_its_result(platform) -> None:
    client, state = platform
    task = client.create_task("goal")
    assert client.training_open() and client.runs() == []
    run = client.start_run(task["id"], 0.5)
    assert state.requests[-1] == ("POST", "/v1/runs", {"task_id": task["id"], "max_gpu_hours": "0.5"})
    seen = []
    done = client.wait_run(run["id"], interval=0.2, on_progress=lambda r: seen.append(spine.progress_bar(r)))
    assert (done["status"], done["progress"], done["result"]["verdict"]) == ("succeeded", 100, "better")
    assert seen == [
        "[#-----------------------]   8%  planning",
        "[##############----------]  60%  training",
        "[######################--]  92%  evaluating",
        "[########################] 100%  succeeded",
    ]
    assert [r["id"] for r in client.runs(task["id"])] == [run["id"]] and client.runs("task-other") == []
    assert client.run(run["id"])["status"] == "succeeded"

    state.script, state.ends = [("planning", 8)], ("failed", {"reason": "needs_detail", "questions": ["Which?"]})
    failed = client.wait_run(client.start_run(task["id"], "1")["id"], interval=0.2)
    assert (failed["status"], failed["progress"]) == ("failed", 8)  # returned, not raised
    assert failed["result"]["questions"] == ["Which?"]

    state.script = [("training", 50)] * 1000
    slow = client.start_run(task["id"], 2)
    with pytest.raises(spine.SpineError, match="did not end within"):
        client.wait_run(slow["id"], interval=0.2, timeout=0.5)
    assert client.cancel_run(slow["id"])["status"] == "cancelled"


def test_run_preferences(platform) -> None:
    client, state = platform
    task = client.create_task("goal")
    client.start_run(task["id"], 1, profile="thorough")
    assert state.requests[-1][2]["profile"] == "thorough"
    client.start_run(task["id"], 1, profile="fast")
    assert state.requests[-1][2]["profile"] == "fast"
    client.start_run(task["id"], 1, profile="balanced")
    assert "profile" not in state.requests[-1][2]
    before = len(state.requests)
    with pytest.raises(spine.SpineError, match="profile"):
        client.start_run(task["id"], 1, profile="extreme")
    assert len(state.requests) == before


def test_a_run_needs_a_usable_budget_and_open_training(platform) -> None:
    client, state = platform
    task = client.create_task("goal")
    before = len(state.requests)
    for bad in (0, -1, "lots", 1000.5, "0.00001", float("nan"), float("inf")):
        with pytest.raises(spine.SpineError, match="max_gpu_hours"):
            client.start_run(task["id"], bad)
    assert len(state.requests) == before
    state.training_open = False
    assert client.training_open() is False
    with pytest.raises(spine.APIError, match="Training is not open yet") as closed:
        client.start_run(task["id"], 1)
    assert closed.value.status == 403
    with pytest.raises(spine.APIError, match="Run not found"):
        client.run("run-of-another-organization")


def test_a_model_is_seen_served_asked_and_deleted(platform) -> None:
    client, state = platform
    assert client.models() == [] and client.serving_open() is True
    state.models["model-1"] = {
        "id": "model-1", "name": "Stock orders", "task_name": "Stock orders", "run_id": "run-1",
        "training": {"seconds": 42.5, "practice_episodes": 640, "steps": 120, "gpu_hours": 0.0118},
        "evaluation": {"verdict": "better", "difference": 1.7, "margin": 0.27, "scenarios": 64},
        "input_schema": {"fields": {"stock": "integer"}}, "output_schema": {"fields": {"order_cases": "integer"}},
        "serving": {"status": "off", "since": None, "decisions": 0, "last_decision_at": None},
    }
    assert [m["id"] for m in client.models()] == ["model-1"]
    assert client.model("model-1")["evaluation"]["verdict"] == "better"
    assert client.rename_model("model-1", "Dispatch")["name"] == "Dispatch"
    assert state.requests[-1] == ("PATCH", "/v1/models/model-1", {"name": "Dispatch"})
    with pytest.raises(spine.APIError, match="Start serving it first") as unserved:
        client.decide("model-1", {"stock": 4})
    assert unserved.value.status == 409
    before = len(state.requests)
    with pytest.raises(spine.SpineError, match="state is a dictionary"):
        client.decide("model-1", [4])  # type: ignore[arg-type]
    assert len(state.requests) == before
    assert client.serve_model("model-1")["serving"]["status"] == "on"
    assert state.requests[-1] == ("POST", "/v1/models/model-1/serve", None)
    client.serve_model("model-1", latency_tier="standard")
    assert state.requests[-1] == ("POST", "/v1/models/model-1/serve", None)
    client.serve_model("model-1", latency_tier="low-latency")
    assert state.requests[-1][2] == {"latency_tier": "low-latency"}
    before = len(state.requests)
    with pytest.raises(spine.SpineError, match="latency_tier"):
        client.serve_model("model-1", latency_tier="turbo")
    assert len(state.requests) == before
    decision = client.decide("model-1", {"stock": 4}, taken={"order_cases": 0})
    assert state.requests[-1] == ("POST", "/v1/models/model-1/decide",
                                  {"state": {"stock": 4}, "taken": {"order_cases": 0}})
    assert decision["action"] == {"order_cases": 3} and decision["agrees_with_taken"] is False
    assert "mode" not in decision and "internal_extra" not in decision
    assert "agrees_with_taken" not in client.decide("model-1", {"stock": 4})
    assert decision["decision_id"] == "d-1" and decision["policy_top"][0]["probability"] == 0.82
    quick = client.decide("model-1", {"stock": 4}, effort="fast")
    assert state.requests[-1] == ("POST", "/v1/models/model-1/decide",
                                  {"state": {"stock": 4}, "effort": "fast"})
    assert quick["latency_ms"] == 0.1
    client.decide("model-1", {"stock": 4}, effort="standard")
    assert state.requests[-1] == ("POST", "/v1/models/model-1/decide", {"state": {"stock": 4}})
    before = len(state.requests)
    for bad in ("max", 0, True):
        with pytest.raises(spine.SpineError, match="effort"):
            client.decide("model-1", {"stock": 4}, effort=bad)  # type: ignore[arg-type]
    for kwargs in ({}, {"reward": float("nan")}, {"reward": True}):
        with pytest.raises(spine.SpineError):
            client.report_outcome("d-1", **kwargs)  # type: ignore[arg-type]
    assert len(state.requests) == before
    recorded = client.report_outcome("d-1", reward=-2, outcome={"late_deliveries": 2})
    assert state.requests[-1] == ("POST", "/v1/outcomes",
                                  {"decision_id": "d-1", "reward": -2.0, "outcome": {"late_deliveries": 2}})
    assert recorded["decision_id"] == "d-1"
    with pytest.raises(spine.APIError, match="Decision not found"):
        client.report_outcome("missing", reward=1)
    assert [m["id"] for m in client.models(served=True)] == ["model-1"]
    answer = client.ask("model-1", "What should I order?")
    assert state.requests[-1] == ("POST", "/v1/chat/completions",
                                  {"model": "model-1", "messages": [{"role": "user", "content": "What should I order?"}]})
    assert answer["choices"][0]["message"]["content"] == "Order 3 cases." and answer["decision"]["action"] == {"order_cases": 3}
    assert client.ask("model-1", [{"role": "user", "content": "And tomorrow?"}])["model"] == "model-1"
    before = len(state.requests)
    for bad in ([], [{"role": "user"}], [{"role": "user", "content": 4}]):
        with pytest.raises(spine.SpineError, match="question is a text"):
            client.ask("model-1", bad)  # type: ignore[arg-type]
    assert len(state.requests) == before
    assert client.openai_base_url == client.base_url + "/v1"
    with pytest.raises(spine.APIError, match="does not exist or you do not have access"):
        client.ask("model-of-another-organization", "Hello")
    assert client.stop_model("model-1")["serving"]["status"] == "off"
    assert client.models(served=True) == []
    state.serving_open = False
    with pytest.raises(spine.APIError, match="Serving is not open yet") as closed:
        client.serve_model("model-1")
    assert closed.value.status == 403
    with pytest.raises(spine.APIError, match="Model not found"):
        client.model("model-of-another-organization")
    client.delete_model("model-1")
    assert client.models() == []


def test_catalog_prompt_and_run_override_are_public(platform) -> None:
    client, state = platform
    assert client.worlds() == [{"id": "city", "name": "City", "description": "Deliver parcels."}]
    task = client.create_task(prompt="Deliver quickly", world_id="city")
    assert state.requests[-1][2] == {"prompt": "Deliver quickly", "world_id": "city"}
    assert task["world_id"] == "city" and "precision" not in task
    assert client.task(task["id"]) == client.tasks()[0] == task
    run = client.start_run(task["id"], 0.1, world_id="town")
    assert run["world_id"] == "town" and state.requests[-1][2]["world_id"] == "town"
    assert "hidden" not in str(run) and "lanes.so" not in str(client.runs())
    assert client.update_task(task["id"], world_id=None)["world_id"] is None
    before = len(state.requests)
    for args in (dict(prompt="text", goal="goal"), dict(prompt=" "), dict(prompt="ok", world_id="../bad")):
        with pytest.raises(spine.SpineError):
            client.create_task(**args)
    assert len(state.requests) == before


def test_review_prompt_download_and_local_input_validation(platform, tmp_path):
    client, state = platform
    prompt = "Goal: Route orders\nSuccess: Less delay"
    task = client.create_task(prompt=prompt, world_id="city", constraints="No overtime")
    state.tasks[task["id"]]["prompt"] = prompt
    ws = tmp_path / "copy"
    client.download_task(task["id"], ws)
    copy = json.loads((ws / "task.json").read_text())
    assert copy["world_id"] == "city" and copy["prompt"] == prompt and "goal" not in copy
    assert copy["constraints"] == "No overtime"
    before = len(state.requests)
    for text in ("", " ", "ü" * 4001, "x\0y"):
        with pytest.raises(spine.SpineError):
            client.create_task(prompt=text)
        with pytest.raises(spine.SpineError):
            client.update_task(task["id"], prompt=text)
    for world_id in (False, 0, []):
        with pytest.raises(spine.SpineError):
            client.update_task(task["id"], world_id=world_id)
    assert len(state.requests) == before


def test_review_model_responses_allow_only_public_fields(platform):
    client, state = platform
    state.models["stock"] = {
        "id": "stock", "name": "Stock", "algorithm": "hidden",
        "training": {"seconds": 6, "optimizer": "hidden", "steps": {"device": "hidden"}},
        "evaluation": {"verdict": "better", "precision": "hidden"},
        "input_schema": {"fields": {"count": "integer"}},
        "output_schema": {"fields": {"description": "/private/hidden"}},
        "serving": {"status": "off", "rollout_precision": "hidden", "since": "lanes.so"},
    }
    for row in (client.models()[0], client.model("stock"), client.rename_model("stock", "New"),
                client.serve_model("stock"), client.stop_model("stock")):
        assert "hidden" not in str(row) and "lanes.so" not in str(row)
        assert row["input_schema"]["fields"]["count"] == "integer"
        assert row["output_schema"] is None
        assert row["training"] == {"seconds": 6}
        assert row["evaluation"] == {"verdict": "better"}


def test_review_model_chat_strips_private_metadata_and_preserves_choices(platform, monkeypatch):
    client, _ = platform
    monkeypatch.setattr(client, "_request", lambda *a, **kw: {
        "model": "stock", "optimizer": "hidden", "decision": {"action": 3, "device": "hidden"},
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "Order 2/3.",
                                             "debug": "hidden"}},
                    {"index": 1, "message": {"role": "assistant", "content": "Open /tmp/hidden"}},
                    {"index": 2, "message": {"content": "See `/private/cache/hidden`"}},
                    {"index": 3, "message": {"content": "Failed [../session/hidden]"}}],
    })
    result = client.ask("stock", "Order?")
    assert "hidden" not in str(result)
    assert result["choices"][0]["message"]["content"] == "Order 2/3."
    assert result["decision"] == {"action": 3}


def test_review_malformed_decision_metadata_does_not_expose_diagnostics(platform, monkeypatch):
    client, _ = platform
    monkeypatch.setattr(client, "_request", lambda *a, **kw: {
        "model": "/private/hidden", "action": {"count": 2}, "confidence": {"device": "hidden"},
        "alternatives": {"device": "hidden"}, "value": -0.4,
        "policy_top": [{"action": {"count": 3}, "probability": {"optimizer": "hidden"}},
                       "hidden", {"action": 4, "prob": 0.2}],
    })
    result = client.decide("stock", {"count": 3})
    assert result["action"] == {"count": 2}
    assert result["value"] == -0.4
    assert result["policy_top"] == [{"action": {"count": 3}}, {"action": 4, "prob": 0.2}]
    assert "hidden" not in str(result)


def test_run_metrics_preserve_public_telemetry_and_strip_internals(platform) -> None:
    client, state = platform
    sample_metrics = {
        "iteration": 48,
        "total_iterations": 64,
        "round": 6,
        "total_rounds": 8,
        "episodes": 76800,
        "steps": 1440,
        "wall_seconds": 312.4,
        "episodes_per_sec": 245.8,
        "eta_seconds": 104.1,
        "gpu_hours_used": 1.38,
        "cpu_hours_used": 0.0,
        "algorithm": "hidden",
        "episodes_bool": True,
        "best": {
            "round": 6, "step": 48, "score": -818.4, "difference": 93.6,
            "optimizer": "hidden",
        },
        "history": [
            {
                "step": 0, "round": 0, "elapsed_seconds": 4.2,
                "policy_score": -942.0, "baseline_score": -912.0,
                "selection_score": -948.5, "difference": -30.0, "margin": 29.0,
                "episodes": 0, "episodes_per_sec": 0.0, "device": "hidden",
            },
            {"step": True, "policy_score": "bad"},
        ],
        "checkpoints": [
            {
                "name": "round-0", "round": 0, "step": 0, "score": -942.0,
                "difference": -30.0, "best": False, "at": "2026-12-16T08:02:04Z",
                "precision": "hidden",
            },
            {
                "name": "../lanes.so", "round": 1, "step": 8, "score": -920.0,
                "best": True, "at": "/tmp/hidden",
            },
        ],
        "events": [
            {
                "at": "2026-12-16T08:02:04Z", "elapsed_seconds": 4.2, "kind": "eval",
                "message": "Eval round 0: score -942.0 (-30.0 vs baseline)",
                "extra": "hidden",
            },
            {
                "at": "2026-12-16T08:02:10Z", "elapsed_seconds": 10.0, "kind": "optimizer",
                "message": "Loaded /tmp/lanes.so on cuda",
            },
            {
                "at": "2026-12-16T08:02:12Z", "elapsed_seconds": 12.0, "kind": "bad_kind",
                "message": "Checkpoint saved",
            },
        ],
    }
    state.runs["run-metrics"] = {
        "id": "run-metrics", "task_id": "task-1", "task_name": "Delivery routing",
        "status": "succeeded", "stage": "done", "progress": 100, "message": "Done.",
        "max_gpu_hours": 4.0, "result": {"verdict": "better", "policy_score": -812.0},
        "metrics": sample_metrics, "reads": 0,
    }

    got = client.run("run-metrics")
    assert "hidden" not in str(got) and "lanes.so" not in str(got) and "cuda" not in str(got)
    m = got["metrics"]
    assert m["iteration"] == 48 and m["total_iterations"] == 64
    assert m["episodes"] == 76800 and m["gpu_hours_used"] == 1.38
    assert m["best"] == {"round": 6, "step": 48, "score": -818.4, "difference": 93.6}
    assert len(m["history"]) == 1
    assert m["history"][0]["policy_score"] == -942.0 and "device" not in m["history"][0]
    assert m["checkpoints"][0] == {
        "name": "round-0", "round": 0, "step": 0, "score": -942.0,
        "difference": -30.0, "best": False, "at": "2026-12-16T08:02:04Z",
    }
    assert "name" not in m["checkpoints"][1] and "at" not in m["checkpoints"][1]
    assert m["checkpoints"][1]["best"] is True and m["checkpoints"][1]["step"] == 8
    assert m["events"] == [
        {
            "at": "2026-12-16T08:02:04Z", "elapsed_seconds": 4.2, "kind": "eval",
            "message": "Eval round 0: score -942.0 (-30.0 vs baseline)",
        },
        {
            "at": "2026-12-16T08:02:12Z", "elapsed_seconds": 12.0,
            "message": "Checkpoint saved",
        },
    ]

    # wait_run returns sanitized metrics as well.
    seen_metrics = []
    waited = client.wait_run("run-metrics", interval=0.2, on_progress=lambda r: seen_metrics.append(r["metrics"]))
    assert waited["metrics"] == m
    assert len(seen_metrics) == 1 and seen_metrics[0]["best"]["score"] == -818.4
