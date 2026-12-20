"""The account client, against a small HTTP server on this machine."""

from __future__ import annotations

import json
import threading
from datetime import date, datetime, timedelta, timezone
from decimal import Decimal
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Iterator, List
from urllib.parse import parse_qs, urlsplit

import pytest

import spine

GOOD_KEY = "test-key-not-a-real-secret"


class _Handler(BaseHTTPRequestHandler):
    seen: List[dict] = []

    def log_message(self, *args: object) -> None:  # keep test output quiet
        pass

    def _send(self, status: int, body: object, headers: dict = {}) -> None:
        raw = json.dumps(body).encode() if not isinstance(body, bytes) else body
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        for name, value in headers.items():
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self) -> None:
        url = urlsplit(self.path)
        type(self).seen.append(
            {"path": url.path, "query": parse_qs(url.query), "agent": self.headers.get("User-Agent")}
        )
        if url.path == "/v1/redirect":
            return self._send(307, {}, {"Location": "http://127.0.0.1:9/elsewhere"})
        if self.headers.get("X-API-Key") != GOOD_KEY:
            return self._send(401, {"detail": "Sign in to Mythein or present a valid API key."})
        if url.path == "/v1/auth/whoami":
            return self._send(200, {"email": "a@example.com", "user_id": "u1", "org_id": "o1", "org_name": "Org"})
        if url.path == "/v1/auth/apikey/me":
            return self._send(200, {"key_id": "k1", "name": "laptop", "note": ""})
        if url.path == "/v1/billing/balance":
            return self._send(200, {"currency": "USD", "balance_micros": 125500000, "balance_usd": "125.500000"})
        if url.path == "/v1/billing/prices":
            return self._send(
                200,
                {"prices": [{"gpu_type": "g1", "usd_micros_per_gpu_hour": 2500000, "usd_per_gpu_hour": "2.500000", "active": True}]},
            )
        if url.path == "/v1/billing/usage":
            return self._send(200, {"rows": [{"hour": "2026-01-01T00:00:00Z", "gpu_hours": "1.5", "cost_micros": 3750000}]})
        if url.path == "/v1/usage/tokens":
            days = int((parse_qs(url.query).get("days") or ["14"])[0])
            return self._send(
                200,
                {
                    "organization_id": "o1",
                    "window_days": days,
                    "totals": {
                        "all_time_tokens": 1248500,
                        "today_tokens": 84200,
                        "week_tokens": 412900,
                        "serving_tokens": 318400,
                        "serving_today_tokens": 24600,
                        "serving_week_tokens": 148200,
                        "training_tokens": 930100,
                        "training_today_tokens": 59600,
                        "training_week_tokens": 264700,
                        "serving_requests_all_time": 2340,
                        "serving_requests_today": 142,
                        "serving_requests_week": 890,
                    },
                    "daily": [
                        {
                            "date": "2026-12-17",
                            "total_tokens": 41200,
                            "prompt_tokens": 28400,
                            "completion_tokens": 12800,
                            "serving_tokens": 11500,
                            "training_tokens": 29700,
                            "serving_requests": 64,
                        },
                        {
                            "date": "2026-12-18",
                            "total_tokens": 84200,
                            "prompt_tokens": 52000,
                            "completion_tokens": 32200,
                            "serving_tokens": 24600,
                            "training_tokens": 59600,
                            "serving_requests": 142,
                        },
                    ],
                    "by_experience": [
                        {
                            "experience_id": "exp-1",
                            "experience_name": "Lean 4 Mathlib Premise & Proof Planner",
                            "served": True,
                            "updated_at": "2026-12-18T20:16:21Z",
                            "total_tokens": 182400,
                            "serving_tokens": 64200,
                            "serving_requests": 412,
                            "last_used_at": "2026-12-18T20:16:21Z",
                        }
                    ],
                },
            )
        if url.path == "/v1/broken":
            return self._send(200, b"not json")
        return self._send(404, {"detail": "Not Found"})


@pytest.fixture
def server() -> Iterator[str]:
    _Handler.seen = []
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), _Handler)
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()
    yield f"http://127.0.0.1:{httpd.server_address[1]}"
    httpd.shutdown()
    httpd.server_close()


def test_whoami_and_key_record(server: str) -> None:
    client = spine.Client(GOOD_KEY, base_url=server)
    assert client.whoami() == spine.WhoAmI(email="a@example.com", user_id="u1", org_id="o1", org_name="Org")
    assert client.api_key_info()["name"] == "laptop"
    assert _Handler.seen[0]["agent"] == f"spine-python/{spine.__version__}"


def test_balance_and_prices_are_exact(server: str) -> None:
    client = spine.Client(GOOD_KEY, base_url=server)
    balance = client.balance()
    assert (balance.currency, balance.micros, balance.usd) == ("USD", 125500000, Decimal("125.5"))
    (price,) = client.prices()
    assert price == spine.Price(active=True)
    assert not hasattr(price, "gpu_type")
    assert not hasattr(price, "usd_per_gpu_hour")


def test_usage_sends_utc_hours(server: str) -> None:
    client = spine.Client(GOOD_KEY, base_url=server)
    east = timezone(timedelta(hours=3))
    rows = client.usage(date(2026, 1, 1), datetime(2026, 1, 2, 3, 0, tzinfo=east))
    assert rows[0]["cost_micros"] == 3750000
    assert _Handler.seen[-1]["query"] == {
        "starting_on": ["2026-01-01T00:00:00Z"],
        "ending_before": ["2026-01-02T00:00:00Z"],
    }
    with pytest.raises(spine.SpineError, match="timezone-aware"):
        client.usage(datetime(2026, 1, 1), "2026-01-02T00:00:00Z")


def test_a_wrong_key_is_an_authentication_error(server: str) -> None:
    with pytest.raises(spine.AuthenticationError) as caught:
        spine.Client("wrong", base_url=server).whoami()
    assert caught.value.status == 401
    assert "valid API key" in str(caught.value)


def test_other_failures_are_api_errors(server: str) -> None:
    client = spine.Client(GOOD_KEY, base_url=server)
    with pytest.raises(spine.APIError) as caught:
        client._get("/v1/nothing")
    assert (caught.value.status, caught.value.detail) == (404, "Not Found")
    with pytest.raises(spine.APIError, match="not JSON"):
        client._get("/v1/broken")
    with pytest.raises(spine.APIError, match="Could not reach"):
        spine.Client(GOOD_KEY, base_url="http://127.0.0.1:9", timeout=2).whoami()


def test_a_redirect_is_not_followed(server: str) -> None:
    with pytest.raises(spine.APIError) as caught:
        spine.Client(GOOD_KEY, base_url=server)._get("/v1/redirect")
    assert caught.value.status == 307
    assert [request["path"] for request in _Handler.seen] == ["/v1/redirect"]


def test_the_key_and_address_come_from_the_usual_places(server: str, monkeypatch: pytest.MonkeyPatch) -> None:
    with pytest.raises(spine.SpineError, match="spine auth login"):
        spine.Client(base_url=server)
    monkeypatch.setenv("SPINE_API_KEY", GOOD_KEY)
    monkeypatch.setenv("SPINE_BASE_URL", server + "/")
    client = spine.Client()
    assert client.base_url == server
    assert client.whoami().email == "a@example.com"
    assert GOOD_KEY not in repr(client)


def test_plain_http_to_another_machine_is_refused() -> None:
    with pytest.raises(spine.SpineError, match="plain HTTP"):
        spine.Client(GOOD_KEY, base_url="http://api.example.com")
    with pytest.raises(spine.SpineError, match="not an http"):
        spine.Client(GOOD_KEY, base_url="ftp://api.example.com")


def test_usage_tokens_parses_totals_daily_and_experiences(server: str) -> None:
    client = spine.Client(GOOD_KEY, base_url=server)
    usage = client.usage.tokens(days=7)
    assert _Handler.seen[-1]["path"] == "/v1/usage/tokens"
    assert _Handler.seen[-1]["query"] == {"days": ["7"]}
    assert usage.organization_id == "o1"
    assert usage.window_days == 7
    assert usage.today_tokens == 84200
    assert usage.week_tokens == 412900
    assert usage.all_time_tokens == 1248500
    assert usage.serving_tokens == 318400
    assert usage.serving_today_tokens == 24600
    assert usage.serving_week_tokens == 148200
    assert usage.training_tokens == 930100
    assert usage.serving_requests_all_time == 2340
    assert usage.serving_requests_today == 142
    assert usage.serving_requests_week == 890
    assert len(usage.daily) == 2
    assert usage.daily[0].date == "2026-12-17"
    assert usage.daily[1].serving_requests == 142
    assert len(usage.by_experience) == 1
    assert usage.by_experience[0].experience_name == "Lean 4 Mathlib Premise & Proof Planner"
    assert usage.by_experience[0].served is True
    assert usage.by_experience[0].updated_at == "2026-12-18T20:16:21Z"

    with pytest.raises(spine.SpineError, match="between 1 and 90"):
        client.usage.tokens(days=0)
    with pytest.raises(spine.SpineError, match="between 1 and 90"):
        client.usage.tokens(days=91)
    with pytest.raises(spine.SpineError, match="between 1 and 90"):
        client.usage.tokens(days=True)  # type: ignore[arg-type]
