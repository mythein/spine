"""The command-line tool and the SDK must agree on the credentials file.

These tests run the built ``spine`` binary against a small local server and
check both directions: a file written by the tool is read by the SDK, and a
file written by the SDK is read by the tool. Build the binary first
(``cargo build``), or point ``SPINE_CLI`` at one. Without a binary the tests
are skipped, unless ``SPINE_REQUIRE_CLI`` is set, which makes that a failure.
"""

from __future__ import annotations

import json
import os
import stat
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Dict, Iterator, List, Tuple

import pytest

from conftest import REPOSITORY
from spine import CredentialStore, StoredKey, get_api_key, has_credentials, resolve_api_key

VALID_KEY = "agreement-test-key-0000"
KEY_ID = "5f0c1b1e-0000-4000-8000-0000000000bb"
SELF_API_KEY = {
    "key_id": KEY_ID,
    "name": "spine-cli-agreement",
    "note": "Created for the agreement test",
    "details": {
        "org_details": {"id": "0a000000-0000-4000-8000-00000000000a", "name": "Example Lab"},
        "user_details": {"id": "0b000000-0000-4000-8000-00000000000b", "email": "ada@example.com"},
    },
}
WHOAMI = {
    "email": "ada@example.com",
    "user_id": "0b000000-0000-4000-8000-00000000000b",
    "org_id": "0a000000-0000-4000-8000-00000000000a",
    "org_name": "Example Lab",
}


def find_cli() -> Path:
    suffix = ".exe" if sys.platform == "win32" else ""
    candidates = []
    if os.environ.get("SPINE_CLI"):
        candidates.append(Path(os.environ["SPINE_CLI"]))
    candidates += [
        REPOSITORY / "target" / "debug" / f"spine{suffix}",
        REPOSITORY / "target" / "release" / f"spine{suffix}",
    ]
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    message = "no spine binary found; run `cargo build` or set SPINE_CLI"
    if os.environ.get("SPINE_REQUIRE_CLI"):
        pytest.fail(message)
    pytest.skip(message)


class Handler(BaseHTTPRequestHandler):
    """The two account routes the tests need, with the fixed contract's shapes."""

    seen: List[Tuple[str, str, str]] = []

    def _reply(self, status: int, body: object) -> None:
        payload = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self) -> None:  # noqa: N802 (the name is set by the base class)
        key = self.headers.get("X-API-Key", "")
        self.seen.append(("GET", self.path, key))
        if key != VALID_KEY:
            self._reply(401, {"detail": "Invalid API key"})
        elif self.path == "/v1/auth/apikey/me":
            self._reply(200, SELF_API_KEY)
        elif self.path == "/v1/auth/whoami":
            self._reply(200, WHOAMI)
        else:
            self._reply(404, {"detail": "Not Found"})

    def log_message(self, format: str, *args: object) -> None:
        pass


@pytest.fixture
def server() -> Iterator[str]:
    Handler.seen = []
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{httpd.server_address[1]}"
    finally:
        httpd.shutdown()
        httpd.server_close()


class Cli:
    def __init__(
        self,
        binary: Path,
        home: Path,
        base_url: str,
        *,
        accept_terms: bool = True,
    ) -> None:
        self.binary = binary
        self.environment: Dict[str, str] = {
            "HOME": str(home),
            "USERPROFILE": str(home),
            "SPINE_BASE_URL": base_url,
        }
        if accept_terms:
            self.environment["SPINE_ACCEPT_TERMS"] = "2026-12-19"

    def run(self, *arguments: str, stdin: str = "") -> "subprocess.CompletedProcess[str]":
        return subprocess.run(
            [str(self.binary), *arguments],
            input=stdin,
            capture_output=True,
            text=True,
            env=self.environment,
            timeout=60,
        )


@pytest.fixture
def cli(isolated_home: Path, server: str) -> Cli:
    return Cli(find_cli(), isolated_home, server)


def test_the_sdk_reads_what_the_cli_wrote(cli: Cli, credentials_path: Path) -> None:
    assert has_credentials() is False

    result = cli.run("auth", "login", stdin=VALID_KEY + "\n")
    assert result.returncode == 0, result.stderr
    assert "Logged in as ada@example.com (Example Lab)" in result.stdout

    # The SDK finds the file in the same place and reads the same key.
    assert credentials_path.is_file()
    assert has_credentials() is True
    assert get_api_key() == VALID_KEY
    assert resolve_api_key() == VALID_KEY

    store = CredentialStore()
    assert store.default_key_id() == KEY_ID
    stored = store.default_key()
    assert stored == StoredKey(
        key=VALID_KEY,
        name="spine-cli-agreement",
        type="manual",
        note="Created for the agreement test",
        details=SELF_API_KEY["details"],
    )
    if sys.platform != "win32":
        assert stat.S_IMODE(credentials_path.stat().st_mode) == 0o600
        assert stat.S_IMODE(credentials_path.parent.stat().st_mode) == 0o700


def test_the_cli_reads_what_the_sdk_wrote(cli: Cli, credentials_path: Path) -> None:
    store = CredentialStore()
    store.add_key(
        KEY_ID,
        StoredKey(
            key=VALID_KEY,
            name="written-by-the-sdk",
            note="From Python",
            details=SELF_API_KEY["details"],
        ),
    )
    store.set_default(KEY_ID)

    # The tool uses the stored key for a live request...
    status = cli.run("auth", "status")
    assert status.returncode == 0, status.stderr
    assert status.stdout == (
        "Credentials available: yes\nSpine accessible: yes\nOrganization: Example Lab\n"
    )
    assert Handler.seen[-1] == ("GET", "/v1/auth/whoami", VALID_KEY)

    # ...sees that a default credential exists...
    login = cli.run("auth", "login", stdin="another-key\n")
    assert login.returncode == 1
    assert "Already logged in" in login.stderr

    # ...and reads its name and organization when removing it.
    logout = cli.run("auth", "logout")
    assert logout.returncode == 0, logout.stderr
    assert "Removed credential 'written-by-the-sdk'" in logout.stdout
    assert "API key organization: Example Lab" in logout.stdout

    # The SDK in turn sees the removal.
    assert has_credentials() is False
    assert CredentialStore().get_key(KEY_ID) is None


def test_both_write_the_same_bytes(cli: Cli, credentials_path: Path) -> None:
    result = cli.run("auth", "login", stdin=VALID_KEY + "\n")
    assert result.returncode == 0, result.stderr
    written_by_cli = credentials_path.read_bytes()

    # Rewriting through the SDK (add a key, remove it again) changes nothing.
    store = CredentialStore()
    store.add_key("temporary", StoredKey(key="temporary-key", name="temporary"))
    assert credentials_path.read_bytes() != written_by_cli
    store.delete_key("temporary")
    assert credentials_path.read_bytes() == written_by_cli

    # Writing the same content from scratch through the SDK gives the same file.
    credentials_path.unlink()
    store.add_key(KEY_ID, StoredKey(**{k: SELF_API_KEY[k] for k in ("name", "note", "details")}, key=VALID_KEY))
    store.set_default(KEY_ID)
    assert credentials_path.read_bytes() == written_by_cli


def test_both_honour_the_environment_key_and_the_file_override(
    cli: Cli, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    elsewhere = tmp_path / "elsewhere" / "creds.json"
    cli.environment["SPINE_CREDENTIALS_FILE"] = str(elsewhere)
    monkeypatch.setenv("SPINE_CREDENTIALS_FILE", str(elsewhere))

    result = cli.run("auth", "login", stdin=VALID_KEY + "\n")
    assert result.returncode == 0, result.stderr
    assert elsewhere.is_file()
    assert get_api_key() == VALID_KEY

    # A key in the environment wins over the stored one, for both.
    cli.environment["SPINE_API_KEY"] = "key-from-the-environment"
    monkeypatch.setenv("SPINE_API_KEY", "key-from-the-environment")
    status = cli.run("auth", "status")
    assert status.returncode == 1
    assert Handler.seen[-1] == ("GET", "/v1/auth/whoami", "key-from-the-environment")
    assert get_api_key() == "key-from-the-environment"


def test_cli_fails_closed_without_legal_consent(isolated_home: Path, server: str) -> None:
    unaccepted = Cli(find_cli(), isolated_home, server, accept_terms=False)
    unaccepted.environment["SPINE_API_KEY"] = VALID_KEY
    consent_path = isolated_home / ".spine" / "consent.json"

    # Non-TTY calls fail closed with exit 1 and zero API requests.
    denied = unaccepted.run("auth", "whoami")
    assert denied.returncode == 1
    assert "Terms not accepted" in denied.stderr
    assert "https://cerebellar.si/terms" in denied.stderr
    assert "https://cerebellar.si/privacy" in denied.stderr
    assert "--accept-terms" in denied.stderr
    assert "SPINE_ACCEPT_TERMS=2026-12-19" in denied.stderr
    assert not consent_path.exists()
    assert Handler.seen == []

    # Interactive TTY prompt defaults to No and exits 1 when declined.
    if sys.platform != "win32":
        import pty
        import select

        def run_pty(answer: bytes, *args: str) -> Tuple[int, str]:
            master_fd, slave_fd = pty.openpty()
            proc = subprocess.Popen(
                [str(unaccepted.binary), *args],
                stdin=slave_fd,
                stdout=slave_fd,
                stderr=slave_fd,
                env=unaccepted.environment,
                close_fds=True,
            )
            os.close(slave_fd)
            chunks: List[bytes] = []
            sent = False
            try:
                while True:
                    ready, _, _ = select.select([master_fd], [], [], 0.2)
                    if ready:
                        try:
                            data = os.read(master_fd, 4096)
                        except OSError:
                            break
                        if not data:
                            break
                        chunks.append(data)
                        if not sent and b"[y/N]:" in b"".join(chunks):
                            os.write(master_fd, answer)
                            sent = True
                    elif proc.poll() is not None:
                        break
            finally:
                os.close(master_fd)
            return proc.wait(timeout=30), b"".join(chunks).decode("utf-8", errors="replace")

        code, output = run_pty(b"n\n", "auth", "whoami")
        assert code == 1, output
        assert "Accept Terms of Use and Privacy Policy? [y/N]:" in output
        assert "Terms not accepted" in output
        assert not consent_path.exists()
        assert Handler.seen == []

        code, output = run_pty(b"y\n", "auth", "whoami")
        assert code == 0, output
        assert consent_path.is_file()
        assert stat.S_IMODE(consent_path.stat().st_mode) == 0o600
        saved = json.loads(consent_path.read_text(encoding="utf-8"))
        assert saved["accepted_version"] == "2026-12-19"
        assert saved["accepted_at"].endswith("Z")
    else:
        accepted = unaccepted.run("--accept-terms", "auth", "whoami")
        assert accepted.returncode == 0, accepted.stderr
        assert consent_path.is_file()
