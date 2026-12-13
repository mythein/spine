"""Checkpoints, checkpoint storage and session traces, against a small HTTP server on
this machine that answers as docs/api.md (part 2) proposes."""

from __future__ import annotations

import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Iterator
from urllib.parse import parse_qs, urlsplit

import pytest

import spine

KEY = "test-key-not-a-real-secret"
RUN = "/v1/training_runs/run-a/checkpoints"


def checkpoint(run: str, kind: str, name: str, created: str) -> dict:
    return {
        "checkpoint_id": f"{kind}/{name}",
        "checkpoint_type": "training" if kind == "weights" else "sampler",
        "spine_path": f"spine://{run}/{kind}/{name}",
        "size_bytes": 4,
        "public": False,
        "created_at": created,
        "expires_at": None,
    }


class Engine:
    def __init__(self) -> None:
        self.all = [checkpoint("run-a", "weights", f"{n:04d}", f"2026-12-{n:02d}T10:00:00Z") for n in range(1, 6)]
        self.requests: list = []
        self.keys_at_storage: list = []
        self.files_pending = 1
        self.files = [{"path": "config.json", "size_bytes": 2}, {"path": "weights/part-0.bin", "size_bytes": 4}]
        self.blobs = {"config.json": b"{}", "weights/part-0.bin": b"\x00\x01\x02\x03", "trace": b"trace!"}
        self.trace_state = ["pending", "ready"]
        self.offered = True


@pytest.fixture()
def engine() -> Iterator[tuple]:
    state = Engine()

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
            base = f"http://127.0.0.1:{self.server.server_address[1]}"
            if url.path.startswith("/blob/"):
                state.keys_at_storage.append(self.headers.get("X-API-Key"))
                return self.send(200, state.blobs[url.path[len("/blob/"):]])
            if self.headers.get("X-API-Key") != KEY:
                return self.send(401, {"detail": "Present a valid API key."})
            length = int(self.headers.get("Content-Length") or 0)
            body = json.loads(self.rfile.read(length)) if length else None
            state.requests.append((method, url.path, body))
            if not state.offered:
                return self.send(404, {"detail": "Not Found"})
            query = parse_qs(url.query)
            if (method, url.path) == ("GET", "/v1/checkpoints"):
                limit, offset = int(query["limit"][0]), int(query["offset"][0])
                newest = list(reversed(state.all))
                return self.send(200, {"checkpoints": newest[offset:offset + limit],
                                       "cursor": {"offset": offset, "limit": limit, "total_count": len(newest)}})
            if (method, url.path) == ("GET", "/v1/checkpoints/storage"):
                return self.send(200, {"as_of": "2026-12-10T12:00:00Z", "rows": [
                    {"user_email": "maya@valecrest.example", "checkpoint_count": 5, "size_bytes": 20}]})
            if (method, url.path) == ("GET", RUN):
                return self.send(200, {"checkpoints": state.all})
            if url.path == "/v1/sessions/sess-1/trace_export":
                status = state.trace_state.pop(0) if len(state.trace_state) > 1 else state.trace_state[0]
                if status == "ready":
                    return self.send(200, {"status": "ready", "url": f"{base}/blob/trace"})
                return self.send(200, {"status": status, "error": "the session has no requests"})
            if url.path.startswith(RUN + "/"):
                rest = url.path[len(RUN) + 1:].split("/")
                if rest[2:] == ["files"]:
                    if state.files_pending:
                        state.files_pending -= 1
                        return self.send(200, {"status": "pending"})
                    files = [dict(f, url=f"{base}/blob/{f['path']}") for f in state.files]
                    return self.send(200, {"status": "ready", "files": files, "expires_at": "2099-01-01T00:00:00Z"})
                if rest[2:] in (["publish"], ["ttl"]) or (method == "DELETE" and len(rest) == 2):
                    return self.send(204)
                if method == "GET" and len(rest) == 2:
                    return self.send(200, checkpoint("run-a", rest[0], rest[1], "2026-12-01T10:00:00Z"))
            return self.send(404, {"detail": "Not Found"})

        def do_GET(self) -> None:
            self.handle_one("GET")

        def do_POST(self) -> None:
            self.handle_one("POST")

        def do_PUT(self) -> None:
            self.handle_one("PUT")

        def do_DELETE(self) -> None:
            self.handle_one("DELETE")

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    client = spine.Client(KEY, base_url=f"http://127.0.0.1:{server.server_address[1]}")
    try:
        yield client, state
    finally:
        server.shutdown()


def test_checkpoints_are_listed_page_by_page_or_for_one_run(engine) -> None:
    client, state = engine
    assert [c["checkpoint_id"] for c in client.checkpoints(limit=2)] == ["weights/0005", "weights/0004"]
    assert len(client.checkpoints(limit=None)) == 5
    assert [c["checkpoint_id"] for c in client.checkpoints("run-a")][0] == "weights/0001"
    with pytest.raises(spine.SpineError):
        client.checkpoints(limit=0)


def test_a_checkpoint_is_read_shared_expired_and_deleted_by_its_path(engine) -> None:
    client, state = engine
    path = "spine://run-a/sampler_weights/final"
    assert client.checkpoint(path)["spine_path"] == path
    client.publish_checkpoint(path)
    client.unpublish_checkpoint(path)
    client.set_checkpoint_ttl(path, 86400)
    client.set_checkpoint_ttl(path, None)
    client.delete_checkpoint(path)
    route = RUN + "/sampler_weights/final"
    assert state.requests[1:] == [
        ("POST", route + "/publish", None),
        ("DELETE", route + "/publish", None),
        ("PUT", route + "/ttl", {"ttl_seconds": 86400}),
        ("PUT", route + "/ttl", {"ttl_seconds": None}),
        ("DELETE", route, None),
    ]
    for bad in ["run-a/weights/1", "spine://run-a/optimizer/1", "spine://run-a/weights/..", "spine://a b/weights/1",
                "spine://run-a/weights/1/extra"]:
        with pytest.raises(spine.SpineError, match="Invalid checkpoint path"):
            client.checkpoint(bad)
    with pytest.raises(spine.SpineError):
        client.set_checkpoint_ttl(path, 0)


def test_a_checkpoint_is_downloaded_whole_without_the_key(engine, tmp_path, monkeypatch) -> None:
    client, state = engine
    monkeypatch.chdir(tmp_path)
    folder = client.download_checkpoint("spine://run-a/weights/0002", interval=0.01)
    assert folder == "run-a_weights_0002"
    assert (tmp_path / folder / "config.json").read_bytes() == b"{}"
    assert (tmp_path / folder / "weights" / "part-0.bin").read_bytes() == b"\x00\x01\x02\x03"
    assert state.keys_at_storage == [None, None]
    with pytest.raises(spine.SpineError, match="not empty"):
        client.download_checkpoint("spine://run-a/weights/0002", interval=0.01)


def test_an_unsafe_or_short_file_leaves_nothing_behind(engine, tmp_path) -> None:
    client, state = engine
    state.files_pending = 0
    state.files = [{"path": "config.json", "size_bytes": 2}, {"path": "../outside", "size_bytes": 1}]
    with pytest.raises(spine.SpineError, match="Unsafe file path"):
        client.download_checkpoint("spine://run-a/weights/0002", tmp_path / "cp")
    assert not (tmp_path / "cp").exists() and not (tmp_path / "outside").exists()
    state.files = [{"path": "config.json", "size_bytes": 2}, {"path": "weights/part-0.bin", "size_bytes": 99}]
    with pytest.raises(spine.APIError, match="did not arrive whole"):
        client.download_checkpoint("spine://run-a/weights/0002", tmp_path / "cp")
    assert not (tmp_path / "cp").exists()


def test_storage_and_a_session_trace(engine, tmp_path, monkeypatch) -> None:
    client, state = engine
    assert client.checkpoint_storage()["rows"][0]["checkpoint_count"] == 5
    monkeypatch.chdir(tmp_path)
    assert client.export_trace("sess-1", interval=0.01) == "sess-1.trace"
    assert (tmp_path / "sess-1.trace").read_bytes() == b"trace!"
    assert client.export_trace("sess-1", url_only=True).endswith("/blob/trace")
    state.trace_state = ["failed"]
    with pytest.raises(spine.APIError, match="no requests"):
        client.export_trace("sess-1", tmp_path / "t.trace")
    with pytest.raises(spine.SpineError):
        client.export_trace(" ")


def test_without_the_engine_api_the_answer_is_not_found(engine) -> None:
    client, state = engine
    state.offered = False
    with pytest.raises(spine.APIError) as raised:
        client.checkpoints()
    assert raised.value.status == 404
