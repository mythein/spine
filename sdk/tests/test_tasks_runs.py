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
            if parts[:2] == ["v1", "tasks"]:
                return self.tasks(method, parts[2:], body, base)
            if parts[:2] == ["v1", "runs"]:
                return self.runs(method, parts[2:], body, parse_qs(url.query))
            self.send(404, {"detail": "Not Found"})

        def tasks(self, method, rest, body, base) -> None:
            if not rest:
                if method == "GET":
                    return self.send(200, {"tasks": list(state.tasks.values())})
                task = {"id": f"task-{len(state.tasks) + 1}", "name": body.get("name") or body["goal"],
                        "success": None, "current_method": None, "constraints": None,
                        "instructions": None, "created_via": "api_key", "files": [], **body}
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
