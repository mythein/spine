"""A small client for the account side of the Spine API.

It answers the first questions a program has: does my key work, whose is it,
what is the balance, what does GPU time cost, what did I use. Training and
sampling clients are not part of the SDK yet.

The key and the base URL are resolved as everywhere else in Spine (see
:mod:`spine.auth` and :mod:`spine.config`), so a machine that has run
``spine auth login`` needs no configuration::

    import spine

    client = spine.Client()
    print(client.whoami().email)

Only the standard library is used.
"""

from __future__ import annotations

import json
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass
from datetime import date, datetime, timezone
from decimal import Decimal
from typing import Any, Dict, List, Optional, Union

from .auth import _Path, resolve_api_key
from .config import resolve_base_url
from .errors import APIError, AuthenticationError, SpineError

_LOCAL_HOSTS = {"localhost", "127.0.0.1", "::1"}

Moment = Union[str, date, datetime]


@dataclass(frozen=True)
class WhoAmI:
    """The user and organization an API key belongs to."""

    email: str
    user_id: str
    org_id: str
    org_name: str


@dataclass(frozen=True)
class Balance:
    """An organization's prepaid balance. ``micros`` is millionths of a dollar."""

    currency: str
    micros: int

    @property
    def usd(self) -> Decimal:
        return Decimal(self.micros) / Decimal(1_000_000)


@dataclass(frozen=True)
class Price:
    """What one GPU-hour of a GPU type costs. ``micros_per_gpu_hour`` is millionths of a dollar."""

    gpu_type: str
    micros_per_gpu_hour: int
    active: bool

    @property
    def usd_per_gpu_hour(self) -> Decimal:
        return Decimal(self.micros_per_gpu_hour) / Decimal(1_000_000)


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    """Never follow a redirect: the API key must not travel to another address."""

    def redirect_request(self, *args: Any, **kwargs: Any) -> None:
        return None


def _hour(moment: Moment) -> str:
    """Render a moment the way the usage route expects it: UTC, ending in ``Z``."""
    if isinstance(moment, str):
        return moment
    if isinstance(moment, datetime):
        if moment.tzinfo is None:
            raise SpineError("Pass a timezone-aware datetime, for example datetime(..., tzinfo=timezone.utc)")
        return moment.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    return moment.strftime("%Y-%m-%dT00:00:00Z")


class Client:
    """Talks to the Spine API with one API key.

    ``api_key`` and ``base_url`` default to what the environment and
    ``spine auth login`` provide. Raises :class:`SpineError` when no key is
    available, and refuses a plain-HTTP base URL unless it is on this machine.
    """

    def __init__(
        self,
        api_key: Optional[str] = None,
        *,
        base_url: Optional[str] = None,
        timeout: float = 30.0,
        credentials_path: _Path = None,
    ) -> None:
        self._api_key = resolve_api_key(api_key, credentials_path=credentials_path)
        self.base_url = resolve_base_url(base_url)
        self.timeout = timeout
        parts = urllib.parse.urlsplit(self.base_url)
        if parts.scheme not in ("http", "https") or not parts.hostname:
            raise SpineError(f"The Spine base URL is not an http(s) address: {self.base_url}")
        if parts.scheme == "http" and parts.hostname not in _LOCAL_HOSTS:
            raise SpineError("Refusing to send an API key over plain HTTP; use an https base URL")
        self._opener = urllib.request.build_opener(_NoRedirect)

    def __repr__(self) -> str:
        return f"Client(base_url={self.base_url!r})"

    # -- requests ----------------------------------------------------------

    def _get(self, path: str, query: Optional[Dict[str, str]] = None) -> Any:
        url = self.base_url + path
        if query:
            url += "?" + urllib.parse.urlencode(query)
        from . import __version__

        request = urllib.request.Request(
            url,
            headers={
                "X-API-Key": self._api_key,
                "Accept": "application/json",
                "User-Agent": f"spine-python/{__version__}",
            },
        )
        try:
            with self._opener.open(request, timeout=self.timeout) as response:
                body = response.read()
        except urllib.error.HTTPError as error:
            detail = _detail(error.read())
            if error.code == 401:
                raise AuthenticationError(
                    detail or "The API key was rejected", status=401, detail=detail
                ) from None
            raise APIError(
                detail or f"The Spine API answered HTTP {error.code}", status=error.code, detail=detail
            ) from None
        except (urllib.error.URLError, OSError) as error:
            reason = getattr(error, "reason", error)
            raise APIError(f"Could not reach the Spine API at {self.base_url}: {reason}") from None
        try:
            return json.loads(body)
        except ValueError:
            raise APIError("The Spine API sent an answer that is not JSON") from None

    # -- account -----------------------------------------------------------

    def whoami(self) -> WhoAmI:
        """Return the user and organization of the key. The quickest check that a key works."""
        data = self._get("/v1/auth/whoami")
        return WhoAmI(
            email=data["email"], user_id=data["user_id"], org_id=data["org_id"], org_name=data["org_name"]
        )

    def api_key_info(self) -> Dict[str, Any]:
        """Return the server's record of this key: its id, name and note. Never the key itself."""
        return self._get("/v1/auth/apikey/me")

    # -- billing -----------------------------------------------------------

    def balance(self) -> Balance:
        """Return the organization's prepaid balance."""
        data = self._get("/v1/billing/balance")
        return Balance(currency=data.get("currency", "USD"), micros=int(data["balance_micros"]))

    def prices(self) -> List[Price]:
        """Return the price of each GPU type per GPU-hour. Empty while none is published."""
        return [
            Price(
                gpu_type=row["gpu_type"],
                micros_per_gpu_hour=int(row["usd_micros_per_gpu_hour"]),
                active=bool(row.get("active", True)),
            )
            for row in self._get("/v1/billing/prices").get("prices", [])
        ]

    def usage(self, starting_on: Moment, ending_before: Moment) -> List[Dict[str, Any]]:
        """Return GPU usage by the hour between two moments.

        Both ends must lie on a UTC hour boundary and be at most 14 days
        apart. A ``date`` means midnight UTC. Each row is the server's own:
        the hour, the kind of work, the GPU type, GPU-hours and cost.
        """
        data = self._get(
            "/v1/billing/usage",
            {"starting_on": _hour(starting_on), "ending_before": _hour(ending_before)},
        )
        return list(data.get("rows", []))


def _detail(body: bytes) -> Optional[str]:
    try:
        detail = json.loads(body).get("detail")
    except (ValueError, AttributeError):
        return None
    if isinstance(detail, str):
        return detail
    return json.dumps(detail) if detail is not None else None
