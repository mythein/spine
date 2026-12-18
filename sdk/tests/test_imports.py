"""Tests for Langfuse, LangSmith and Hugging Face importers in the Python SDK."""

from __future__ import annotations

import base64
import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Callable, Iterator, Tuple
from urllib.parse import parse_qs, urlsplit

import pytest

import spine


class _ExperienceUploadState:
    def __init__(self) -> None:
        self.files: dict[str, list[dict[str, Any]]] = {}
        self.pending: dict[str, dict[str, Any]] = {}
        self.keys_seen_by_storage: list[str | None] = []
        self._seq = 0

    def next_file_id(self) -> str:
        self._seq += 1
        return f"file-{self._seq}"


@pytest.fixture
def platform() -> Iterator[Tuple[spine.Client, _ExperienceUploadState]]:
    state = _ExperienceUploadState()
    exp_id = "00000000-0000-4000-8000-0000000000e1"
    state.files[exp_id] = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args: object) -> None:
            pass

        def _send(self, status: int, body: Any) -> None:
            raw = json.dumps(body).encode("utf-8") if body is not None else b""
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            if raw:
                self.wfile.write(raw)

        def do_GET(self) -> None:
            if self.path == f"/v1/experiences/{exp_id}/files":
                return self._send(200, {"files": state.files[exp_id]})
            self._send(404, {"detail": "not found"})

        def do_POST(self) -> None:
            length = int(self.headers.get("Content-Length") or 0)
            req = json.loads(self.rfile.read(length).decode("utf-8")) if length else {}
            if self.path == f"/v1/experiences/{exp_id}/files":
                fid = state.next_file_id()
                record = {
                    "file_id": fid,
                    "kind": req["kind"],
                    "name": req["name"],
                    "size_bytes": req["size_bytes"],
                    "content_type": req.get("content_type", "application/octet-stream"),
                    "status": "pending",
                    "created_at": "2026-12-18T00:00:00Z",
                }
                state.pending[fid] = record
                port = self.server.server_address[1]
                return self._send(
                    201,
                    {
                        "file": record,
                        "upload": {
                            "url": f"http://127.0.0.1:{port}/storage/{fid}",
                            "headers": {"Content-Type": record["content_type"]},
                        },
                    },
                )
            if self.path.startswith(f"/v1/experiences/{exp_id}/files/") and self.path.endswith("/complete"):
                fid = self.path.split("/")[-2]
                rec = state.pending.pop(fid)
                rec["status"] = "ready"
                state.files[exp_id].append(rec)
                return self._send(200, rec)
            self._send(404, {"detail": "not found"})

        def do_PUT(self) -> None:
            length = int(self.headers.get("Content-Length") or 0)
            if length:
                self.rfile.read(length)
            state.keys_seen_by_storage.append(self.headers.get("X-API-Key"))
            self.send_response(200)
            self.send_header("Content-Length", "0")
            self.end_headers()

        def do_DELETE(self) -> None:
            self._send(204, None)

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        client = spine.Client("test-key", base_url=f"http://127.0.0.1:{server.server_address[1]}")
        yield client, state
    finally:
        server.shutdown()
        server.server_close()


def _stub_server(handler_fn: Callable[[str, str, str, dict], Tuple[int, Any]]) -> Iterator[str]:
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args: object) -> None:
            pass

        def _handle(self, method: str) -> None:
            length = int(self.headers.get("Content-Length") or 0)
            body = self.rfile.read(length).decode("utf-8", errors="replace") if length else ""
            status, payload = handler_fn(method, self.path, body, dict(self.headers))
            raw = json.dumps(payload).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def do_GET(self) -> None:
            self._handle("GET")

        def do_POST(self) -> None:
            self._handle("POST")

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        yield f"http://127.0.0.1:{server.server_address[1]}"
    finally:
        server.shutdown()
        server.server_close()


def test_import_langfuse_uploads_redacted_jsonl_and_summary(platform, tmp_path: Path) -> None:  # noqa: F811
    client, state = platform
    exp_id = "00000000-0000-4000-8000-0000000000e1"
    expected_auth = "Basic " + base64.b64encode(b"pk-lf-1:sk-lf-2").decode("ascii")

    def handle(method: str, path: str, body: str, headers: dict) -> Tuple[int, Any]:
        assert headers.get("Authorization") == expected_auth
        if path.startswith("/api/public/traces?"):
            return 200, {
                "data": [
                    {
                        "id": "tr-1",
                        "timestamp": "2026-12-15T10:00:00Z",
                        "name": "router",
                        "sessionId": "s-1",
                        "tags": ["prod"],
                        "latency": 0.42,
                        "totalCost": 0.0012,
                        "input": {"prompt": "private text"},
                        "output": {"route": "fast"},
                        "observations": ["obs-1"],
                        "scores": ["sc-1"],
                    }
                ],
                "meta": {"page": 1, "limit": 20, "totalPages": 1, "totalItems": 1},
            }
        if path == "/api/public/traces/tr-1":
            return 200, {
                "id": "tr-1",
                "timestamp": "2026-12-15T10:00:00Z",
                "name": "router",
                "sessionId": "s-1",
                "tags": ["prod"],
                "latency": 0.42,
                "totalCost": 0.0012,
                "input": {"prompt": "private text"},
                "output": {"route": "fast"},
                "observations": [
                    {
                        "type": "GENERATION",
                        "name": "classify",
                        "model": "qwen3-8b",
                        "level": "DEFAULT",
                        "latency": 0.15,
                        "usageDetails": {"input": 90, "output": 10, "total": 100},
                        "calculatedTotalCost": 0.0003,
                    }
                ],
                "scores": [
                    {"name": "user-feedback", "value": 1, "dataType": "BOOLEAN"},
                    {"name": "corr", "stringValue": "thorough", "dataType": "CORRECTION"},
                ],
            }
        return 404, {"detail": "not found"}

    with _stub_context(handle) as url:
        out_path = tmp_path / "lf.jsonl"
        result = client.import_langfuse(
            exp_id,
            public_key="pk-lf-1",
            secret_key="sk-lf-2",
            host=url,
            tags=["prod"],
            min_scores={"user-feedback": 1},
            output=out_path,
        )
        assert result.source == "langfuse"
        assert len(result.records) == 1
        rec = result.records[0]
        assert rec["record_type"] == "trace"
        assert rec["scores"] == {"user-feedback": 1}
        assert rec["spans"][0]["model"] == "qwen3-8b"
        assert rec["io_summary"]["has_correction"] is True
        assert "input" not in rec and "output" not in rec and "expected_output" not in rec
        assert len(result.files) == 2
        assert [(f["kind"], f["name"]) for f in client.experiences.files(exp_id)] == [
            ("data", "langfuse_traces.jsonl"),
            ("context", "langfuse_traces_summary.md"),
        ]
        # Storage never sees the Spine API key, and local JSONL matches records.
        assert state.keys_seen_by_storage == [None, None]
        assert json.loads(out_path.read_text(encoding="utf-8").strip()) == rec

        # Opting into include_io retains raw payloads.
        full = spine.import_langfuse(
            public_key="pk-lf-1",
            secret_key="sk-lf-2",
            host=url,
            include_io=True,
        )
        assert full.records[0]["input"] == {"prompt": "private text"}
        assert full.records[0]["expected_output"] == "thorough"


def test_import_langsmith_resolves_project_children_and_feedback(platform) -> None:  # noqa: F811
    client, _ = platform
    exp_id = "00000000-0000-4000-8000-0000000000e1"

    def handle(method: str, path: str, body: str, headers: dict) -> Tuple[int, Any]:
        assert headers.get("X-Api-Key") == "lsv2_pt_abc"
        if method == "GET" and path.startswith("/api/v1/sessions"):
            return 200, [{"id": "11111111-2222-3333-4444-555555555555", "name": "support-bot"}]
        if method == "POST" and path == "/api/v1/runs/query":
            req = json.loads(body)
            if req.get("is_root"):
                return 200, {
                    "runs": [
                        {
                            "id": "r-1",
                            "name": "agent",
                            "run_type": "chain",
                            "status": "success",
                            "start_time": "2026-12-15T12:00:00Z",
                            "end_time": "2026-12-15T12:00:01Z",
                            "prompt_tokens": 40,
                            "completion_tokens": 20,
                            "total_tokens": 60,
                            "total_cost": 0.0004,
                            "tags": ["prod"],
                            "inputs": {"q": "hi"},
                            "outputs": {"a": "ok"},
                            "extra": {"metadata": {"thread_id": "t-7"}},
                        }
                    ],
                    "cursor": None,
                }
            return 200, {
                "runs": [
                    {
                        "id": "c-1",
                        "name": "lookup_policy",
                        "run_type": "tool",
                        "status": "success",
                        "start_time": "2026-12-15T12:00:00Z",
                        "end_time": "2026-12-15T12:00:00.200Z",
                    }
                ]
            }
        if method == "GET" and path.startswith("/api/v1/feedback"):
            return 200, [{"id": "fb-1", "run_id": "r-1", "key": "resolved", "score": 1.0}]
        return 404, {"detail": "not found"}

    with _stub_context(handle) as url:
        result = client.import_langsmith(
            exp_id,
            api_key="lsv2_pt_abc",
            host=url,
            project="support-bot",
            tags=["prod"],
            only_scored=True,
        )
        assert result.source == "langsmith"
        assert len(result.records) == 1
        rec = result.records[0]
        assert rec["session_id"] == "t-7"
        assert rec["scores"] == {"resolved": 1.0}
        assert rec["spans"][0]["name"] == "lookup_policy"
        assert [(f["kind"], f["name"]) for f in client.experiences.files(exp_id)] == [
            ("data", "langsmith_runs.jsonl"),
            ("context", "langsmith_runs_summary.md"),
        ]


def test_import_huggingface_paginates_and_uploads(platform) -> None:  # noqa: F811
    client, _ = platform
    exp_id = "00000000-0000-4000-8000-0000000000e1"

    def handle(method: str, path: str, body: str, headers: dict) -> Tuple[int, Any]:
        assert headers.get("Authorization") == "Bearer hf_test_tok"
        parsed = urlsplit(path)
        qs = parse_qs(parsed.query)
        if parsed.path == "/splits":
            return 200, {"splits": [{"dataset": "org/dispatch", "config": "default", "split": "train"}]}
        if parsed.path == "/rows":
            offset = int(qs["offset"][0])
            length = int(qs["length"][0])
            all_rows = [{"row_idx": i, "row": {"state": i, "action": i % 2, "reward": float(i)}} for i in range(150)]
            return 200, {"num_rows_total": 150, "rows": all_rows[offset : offset + length]}
        if parsed.path == "/info":
            return 200, {"dataset_info": {"description": "Synthetic dispatch decisions"}}
        return 404, {"error": "not found"}

    with _stub_context(handle) as url:
        result = client.import_huggingface(
            exp_id,
            "org/dispatch",
            split="train",
            limit=120,
            host=url,
            token="hf_test_tok",
        )
        assert result.source == "huggingface"
        assert len(result.records) == 120
        assert result.records[0] == {"state": 0, "action": 0, "reward": 0.0}
        assert result.records[-1] == {"state": 119, "action": 1, "reward": 119.0}
        assert result.stats["num_rows_total"] == 150
        assert [(f["kind"], f["name"]) for f in client.experiences.files(exp_id)] == [
            ("data", "org_dispatch_train.jsonl"),
            ("context", "org_dispatch_train_summary.md"),
        ]


def test_importers_reject_plain_http_remote_hosts() -> None:
    with pytest.raises(spine.SpineError, match="unencrypted"):
        spine.import_langfuse(public_key="pk", secret_key="sk", host="http://langfuse.example.com")
    with pytest.raises(spine.SpineError, match="unencrypted"):
        spine.import_langsmith(api_key="ls", host="http://smith.example.com")
    with pytest.raises(spine.SpineError, match="unencrypted"):
        spine.import_huggingface("gradiated/yoda", host="http://datasets.example.com")


class _stub_context:
    def __init__(self, handler_fn: Callable[[str, str, str, dict], Tuple[int, Any]]) -> None:
        self._gen = _stub_server(handler_fn)

    def __enter__(self) -> str:
        return next(self._gen)

    def __exit__(self, *args: object) -> None:
        try:
            next(self._gen)
        except StopIteration:
            pass
