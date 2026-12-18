"""A small client for the account side of the Spine API.

It answers the first questions a program has: does my key work, whose is it,
what is the balance, what does GPU time cost, what did I use; it manages
persistent projects and always-on experiences. Low-level training and sampling
clients are not part of the SDK yet.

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
import math
import os
import re
import tempfile
import time
import unicodedata
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass
from datetime import date, datetime, timezone
from decimal import Decimal
from typing import Any, Callable, Dict, Iterable, List, Mapping, Optional, Sequence, Tuple, Union

from .auth import _Path, resolve_api_key
from .config import resolve_base_url
from .errors import APIError, AuthenticationError, SpineError
from .experiences import (
    ExperiencesClient,
    ProjectsClient,
    contains_forbidden as _opaque_contains_forbidden,
    is_safe_public_text as _opaque_is_safe_public_text,
)
from .imports import (
    ImportResult,
    import_huggingface as _import_huggingface,
    import_langfuse as _import_langfuse,
    import_langsmith as _import_langsmith,
    serialize_jsonl,
)

_LOCAL_HOSTS = {"localhost", "127.0.0.1", "::1"}

Moment = Union[str, date, datetime]


@dataclass(frozen=True)
class WhoAmI:
    """The user and organization an API key belongs to."""

    email: str
    user_id: str
    org_id: str
    org_name: str
    org_kind: Optional[str] = None
    org_role: Optional[str] = None
    onboarding_completed: Optional[bool] = None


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


@dataclass(frozen=True)
class TokenUsageTotals:
    """Aggregate token and serving request counts for an organization."""

    all_time_tokens: int
    today_tokens: int
    week_tokens: int
    serving_tokens: int
    serving_today_tokens: int
    serving_week_tokens: int
    training_tokens: int
    training_today_tokens: int
    training_week_tokens: int
    serving_requests_all_time: int
    serving_requests_today: int
    serving_requests_week: int


@dataclass(frozen=True)
class TokenUsageDay:
    """One UTC calendar day in the contiguous token usage window."""

    date: str
    total_tokens: int
    prompt_tokens: int
    completion_tokens: int
    serving_tokens: int
    training_tokens: int
    serving_requests: int


@dataclass(frozen=True)
class ExperienceTokenUsage:
    """Per-experience token and serving usage summary."""

    experience_id: str
    experience_name: str
    served: bool
    updated_at: Optional[str]
    total_tokens: int
    serving_tokens: int
    serving_requests: int
    last_used_at: Optional[str]


@dataclass(frozen=True)
class TokenUsage:
    """Organization token usage breakdown from ``GET /v1/usage/tokens``."""

    organization_id: str
    window_days: int
    totals: TokenUsageTotals
    daily: Tuple[TokenUsageDay, ...]
    by_experience: Tuple[ExperienceTokenUsage, ...]

    @property
    def all_time_tokens(self) -> int:
        return self.totals.all_time_tokens

    @property
    def today_tokens(self) -> int:
        return self.totals.today_tokens

    @property
    def week_tokens(self) -> int:
        return self.totals.week_tokens

    @property
    def serving_tokens(self) -> int:
        return self.totals.serving_tokens

    @property
    def serving_today_tokens(self) -> int:
        return self.totals.serving_today_tokens

    @property
    def serving_week_tokens(self) -> int:
        return self.totals.serving_week_tokens

    @property
    def training_tokens(self) -> int:
        return self.totals.training_tokens

    @property
    def serving_requests_all_time(self) -> int:
        return self.totals.serving_requests_all_time

    @property
    def serving_requests_today(self) -> int:
        return self.totals.serving_requests_today

    @property
    def serving_requests_week(self) -> int:
        return self.totals.serving_requests_week


class UsageClient:
    """Token and billing usage access on :class:`Client`.

    Call ``client.usage.tokens(days=14)`` for daily, weekly, all-time, serving,
    and per-experience token usage. Calling ``client.usage(start, end)``
    directly continues to query hourly billing usage for backwards compatibility.
    """

    def __init__(self, client: Client) -> None:
        self._client = client

    def __call__(self, starting_on: Moment, ending_before: Moment) -> List[Dict[str, Any]]:
        """Return GPU usage by the hour between two moments."""
        data = self._client._get(
            "/v1/billing/usage",
            {"starting_on": _hour(starting_on), "ending_before": _hour(ending_before)},
        )
        return list(data.get("rows", []))

    def tokens(self, days: int = 14) -> TokenUsage:
        """Return organization token and serving usage for the past ``days`` UTC days (1..90)."""
        if isinstance(days, bool) or not isinstance(days, int) or days < 1 or days > 90:
            raise SpineError("days must be an integer between 1 and 90")
        data = self._client._get("/v1/usage/tokens", {"days": str(days)})
        if not isinstance(data, Mapping):
            raise APIError("The Spine API sent an unexpected token usage response")
        raw_totals = data.get("totals") if isinstance(data.get("totals"), Mapping) else {}
        totals = TokenUsageTotals(
            all_time_tokens=_parse_nonneg_int(raw_totals.get("all_time_tokens")),
            today_tokens=_parse_nonneg_int(raw_totals.get("today_tokens")),
            week_tokens=_parse_nonneg_int(raw_totals.get("week_tokens")),
            serving_tokens=_parse_nonneg_int(raw_totals.get("serving_tokens")),
            serving_today_tokens=_parse_nonneg_int(raw_totals.get("serving_today_tokens")),
            serving_week_tokens=_parse_nonneg_int(raw_totals.get("serving_week_tokens")),
            training_tokens=_parse_nonneg_int(raw_totals.get("training_tokens")),
            training_today_tokens=_parse_nonneg_int(raw_totals.get("training_today_tokens")),
            training_week_tokens=_parse_nonneg_int(raw_totals.get("training_week_tokens")),
            serving_requests_all_time=_parse_nonneg_int(raw_totals.get("serving_requests_all_time")),
            serving_requests_today=_parse_nonneg_int(raw_totals.get("serving_requests_today")),
            serving_requests_week=_parse_nonneg_int(raw_totals.get("serving_requests_week")),
        )
        daily_rows: List[TokenUsageDay] = []
        for row in data.get("daily") or []:
            if not isinstance(row, Mapping):
                continue
            daily_rows.append(
                TokenUsageDay(
                    date=str(row.get("date") or ""),
                    total_tokens=_parse_nonneg_int(row.get("total_tokens")),
                    prompt_tokens=_parse_nonneg_int(row.get("prompt_tokens")),
                    completion_tokens=_parse_nonneg_int(row.get("completion_tokens")),
                    serving_tokens=_parse_nonneg_int(row.get("serving_tokens")),
                    training_tokens=_parse_nonneg_int(row.get("training_tokens")),
                    serving_requests=_parse_nonneg_int(row.get("serving_requests")),
                )
            )
        exp_rows: List[ExperienceTokenUsage] = []
        for row in data.get("by_experience") or []:
            if not isinstance(row, Mapping):
                continue
            raw_name = str(row.get("experience_name") or "").strip()
            exp_id = str(row.get("experience_id") or "")
            safe_name = raw_name or exp_id or "Experience"
            updated_at = row.get("updated_at")
            last_used_at = row.get("last_used_at")
            exp_rows.append(
                ExperienceTokenUsage(
                    experience_id=exp_id,
                    experience_name=safe_name,
                    served=bool(row.get("served", False)),
                    updated_at=str(updated_at) if isinstance(updated_at, str) and updated_at else None,
                    total_tokens=_parse_nonneg_int(row.get("total_tokens")),
                    serving_tokens=_parse_nonneg_int(row.get("serving_tokens")),
                    serving_requests=_parse_nonneg_int(row.get("serving_requests")),
                    last_used_at=str(last_used_at) if isinstance(last_used_at, str) and last_used_at else None,
                )
            )
        return TokenUsage(
            organization_id=str(data.get("organization_id") or ""),
            window_days=_parse_nonneg_int(data.get("window_days"), default=days),
            totals=totals,
            daily=tuple(daily_rows),
            by_experience=tuple(exp_rows),
        )


def _parse_nonneg_int(value: Any, *, default: int = 0) -> int:
    if isinstance(value, bool):
        return default
    try:
        parsed = int(value)
    except (TypeError, ValueError):
        return default
    return parsed if parsed >= 0 else default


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
        self.projects = ProjectsClient(self)
        self.experiences = ExperiencesClient(self)
        self.usage = UsageClient(self)

    def __repr__(self) -> str:
        return f"Client(base_url={self.base_url!r})"

    # -- requests ----------------------------------------------------------

    def _get(self, path: str, query: Optional[Dict[str, str]] = None) -> Any:
        return self._request("GET", path, query)

    def _request(
        self,
        method: str,
        path: str,
        query: Optional[Dict[str, str]] = None,
        body: Any = None,
        timeout: Optional[float] = None,
    ) -> Any:
        url = self.base_url + path
        if query:
            url += "?" + urllib.parse.urlencode(query)
        from . import __version__

        headers = {
            "X-API-Key": self._api_key,
            "Accept": "application/json",
            "User-Agent": f"spine-python/{__version__}",
        }
        data = None
        if body is not None:
            data = json.dumps(body).encode()
            headers["Content-Type"] = "application/json"
        request = urllib.request.Request(url, data=data, headers=headers, method=method)
        try:
            with self._opener.open(request, timeout=timeout or self.timeout) as response:
                body = response.read()
                if response.status == 204 or not body:
                    return None
        except urllib.error.HTTPError as error:
            detail = _detail(error.read())
            if path.startswith(
                (
                    "/v1/tasks",
                    "/v1/runs",
                    "/v1/models",
                    "/v1/chat",
                    "/v1/projects",
                    "/v1/experiences",
                    "/v1/outcomes",
                    "/v1/usage",
                )
            ):
                allowed = (
                    (_public_text(detail) and not _opaque_contains_forbidden(detail))
                    or (error.code == 422 and _public_validation_detail(detail))
                )
                if not allowed:
                    detail = None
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
            email=data["email"],
            user_id=data["user_id"],
            org_id=data["org_id"],
            org_name=data["org_name"],
            org_kind=data.get("org_kind"),
            org_role=data.get("org_role"),
            onboarding_completed=data.get("onboarding_completed"),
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

    # -- imports -----------------------------------------------------------

    def _upload_import_result(
        self, experience_id: str, result: ImportResult, *, include_summary: bool = True
    ) -> ImportResult:
        with tempfile.TemporaryDirectory() as tmp:
            data_path = os.path.join(tmp, result.data_filename)
            with open(data_path, "w", encoding="utf-8") as handle:
                handle.write(serialize_jsonl(result.records))
            uploaded = [
                self.experiences.upload_file(
                    experience_id, data_path, kind="data", name=result.data_filename
                )
            ]
            if include_summary:
                summary_path = os.path.join(tmp, result.summary_filename)
                with open(summary_path, "w", encoding="utf-8") as handle:
                    handle.write(result.summary_markdown)
                uploaded.append(
                    self.experiences.upload_file(
                        experience_id, summary_path, kind="context", name=result.summary_filename
                    )
                )
        result.files = uploaded
        return result

    def import_langfuse(
        self,
        experience_id: str,
        *,
        public_key: Optional[str] = None,
        secret_key: Optional[str] = None,
        host: Optional[str] = None,
        tags: Iterable[str] = (),
        environment: Optional[str] = None,
        trace_name: Optional[str] = None,
        user_id: Optional[str] = None,
        session_id: Optional[str] = None,
        from_time: Optional[str] = None,
        to_time: Optional[str] = None,
        min_scores: Optional[Union[Mapping[str, float], Sequence[Tuple[str, float]]]] = None,
        only_scored: bool = False,
        limit: int = 200,
        include_io: bool = False,
        fetch_observations: bool = True,
        file_name: Optional[str] = None,
        include_summary: bool = True,
        output: Optional[PathLike] = None,
    ) -> ImportResult:
        """Pull traces, spans and scores from Langfuse and upload them to an experience."""
        result = _import_langfuse(
            public_key=public_key,
            secret_key=secret_key,
            host=host,
            tags=tags,
            environment=environment,
            trace_name=trace_name,
            user_id=user_id,
            session_id=session_id,
            from_time=from_time,
            to_time=to_time,
            min_scores=min_scores,
            only_scored=only_scored,
            limit=limit,
            include_io=include_io,
            fetch_observations=fetch_observations,
            file_name=file_name,
            output=output,
            timeout=self.timeout,
        )
        return self._upload_import_result(experience_id, result, include_summary=include_summary)

    def import_langsmith(
        self,
        experience_id: str,
        *,
        api_key: Optional[str] = None,
        host: Optional[str] = None,
        project: Optional[str] = None,
        tags: Iterable[str] = (),
        filter_expr: Optional[str] = None,
        from_time: Optional[str] = None,
        to_time: Optional[str] = None,
        min_scores: Optional[Union[Mapping[str, float], Sequence[Tuple[str, float]]]] = None,
        only_scored: bool = False,
        limit: int = 200,
        include_io: bool = False,
        fetch_children: bool = True,
        file_name: Optional[str] = None,
        include_summary: bool = True,
        output: Optional[PathLike] = None,
    ) -> ImportResult:
        """Pull root runs, child spans and feedback from LangSmith and upload them to an experience."""
        result = _import_langsmith(
            api_key=api_key,
            host=host,
            project=project,
            tags=tags,
            filter_expr=filter_expr,
            from_time=from_time,
            to_time=to_time,
            min_scores=min_scores,
            only_scored=only_scored,
            limit=limit,
            include_io=include_io,
            fetch_children=fetch_children,
            file_name=file_name,
            output=output,
            timeout=self.timeout,
        )
        return self._upload_import_result(experience_id, result, include_summary=include_summary)

    def import_huggingface(
        self,
        experience_id: str,
        dataset: str,
        *,
        config: Optional[str] = None,
        split: Optional[str] = None,
        offset: int = 0,
        limit: int = 1000,
        host: Optional[str] = None,
        token: Optional[str] = None,
        file_name: Optional[str] = None,
        include_summary: bool = True,
        output: Optional[PathLike] = None,
    ) -> ImportResult:
        """Import rows from a Hugging Face Hub dataset split and upload them to an experience."""
        result = _import_huggingface(
            dataset,
            config=config,
            split=split,
            offset=offset,
            limit=limit,
            host=host,
            token=token,
            file_name=file_name,
            output=output,
            timeout=self.timeout,
        )
        return self._upload_import_result(experience_id, result, include_summary=include_summary)

    # -- inference & outcomes ----------------------------------------------

    def decide(
        self,
        model_id: str,
        state: Dict[str, Any],
        *,
        taken: Any = None,
        effort: Optional[str] = None,
        session_id: Optional[str] = None,
        reset_session: Optional[bool] = None,
        feedback: Optional[Mapping[str, Any]] = None,
    ) -> Dict[str, Any]:
        """Ask a served model what to do in ``state``. No language model is asked.

        Returns ``action``, ``confidence`` (0 to 1, or ``None`` for continuous
        policies), ``alternatives`` and ``policy_top`` (the actions it weighed,
        each with a ``probability``), ``value`` (the outcome it expects),
        ``decision_id`` (to report the outcome against with :meth:`report_outcome`)
        and, when reported, ``latency_ms``. With ``taken``, what your own system
        did in this state, the answer also carries ``agrees_with_taken``.
        ``effort`` is ``fast``, ``standard`` (the default) or ``deep``. For
        stateful/adaptive models, pass ``session_id`` (and ``reset_session=True``
        at episode boundaries) and optional ``feedback``.
        """
        if not isinstance(state, dict):
            raise SpineError("state is a dictionary in the form the model's input_schema gives")
        body: Dict[str, Any] = {"state": state}
        if taken is not None:
            body["taken"] = taken
        if effort is not None:
            if effort not in ("fast", "standard", "deep"):
                raise SpineError("effort must be fast, standard or deep")
            if effort != "standard":
                body["effort"] = effort
        if session_id is not None:
            body["session_id"] = _validate_session_id(session_id)
        if reset_session is not None:
            if not isinstance(reset_session, bool):
                raise SpineError("reset_session must be a boolean")
            if reset_session and session_id is None:
                raise SpineError("reset_session requires session_id")
            if reset_session:
                body["reset_session"] = True
        if feedback is not None:
            body["feedback"] = _validate_feedback(feedback)
        return _public_decision(self._request("POST", f"/v1/models/{_segment(model_id)}/decide", body=body))

    def report_outcome(
        self, decision_id: str, *, reward: Optional[float] = None, outcome: Any = None
    ) -> Dict[str, Any]:
        """Report what happened after a decision: the ``reward`` it earned, the
        ``outcome`` in your own form (any JSON), or both. One outcome a
        decision. They are kept with the decision for drift and retraining.
        """
        if reward is None and outcome is None:
            raise SpineError("give the reward, the outcome or both")
        body: Dict[str, Any] = {"decision_id": decision_id}
        if reward is not None:
            if (
                isinstance(reward, bool)
                or not isinstance(reward, (int, float))
                or not math.isfinite(reward)
            ):
                raise SpineError("reward is a finite number")
            body["reward"] = float(reward)
        if outcome is not None:
            body["outcome"] = outcome
        raw = self._request("POST", "/v1/outcomes", body=body)
        if not isinstance(raw, dict):
            raw = {}
        clean: Dict[str, Any] = {
            "decision_id": raw["decision_id"] if isinstance(raw.get("decision_id"), str) else decision_id,
            "recorded": True,
        }
        raw_reward = raw.get("reward")
        if isinstance(raw_reward, (int, float)) and not isinstance(raw_reward, bool):
            clean["reward"] = raw_reward
        raw_recorded_at = raw.get("recorded_at")
        if isinstance(raw_recorded_at, str):
            clean["recorded_at"] = raw_recorded_at
        return clean

    def ask(self, model_id: str, question: Union[str, List[Dict[str, str]]]) -> Dict[str, Any]:
        """Ask a served model a question in words.

        ``question`` is a text, or a conversation as a list of
        ``{"role": "user" | "assistant", "content": ...}``. The answer is an
        OpenAI-style chat completion: the text is at
        ``answer["choices"][0]["message"]["content"]`` and the decision it was
        written from at ``answer["decision"]``. The same route answers the
        OpenAI client: ``OpenAI(base_url=client.openai_base_url, api_key=<your key>)``
        with ``model=model_id``.
        """
        messages = [{"role": "user", "content": question}] if isinstance(question, str) else list(question)
        if not messages or not all(isinstance(m, dict) and isinstance(m.get("content"), str) for m in messages):
            raise SpineError("question is a text, or a list of messages with a role and a content")
        # An answer in words takes longer than a decision.
        answer = self._request(
            "POST",
            "/v1/chat/completions",
            body={"model": model_id, "messages": messages},
            timeout=max(self.timeout, 180.0),
        )
        return _public_answer(answer)

    @property
    def openai_base_url(self) -> str:
        """The address an OpenAI-compatible client takes as its ``base_url``."""
        return self.base_url + "/v1"


PathLike = Union[str, "os.PathLike[str]"]
_TASK_FIELDS = (
    "name", "goal", "prompt", "project", "success", "current_method", "constraints", "instructions"
)
_TASK_KEYS = (
    "id", "champion_model_id", "created_via", "created_by", "created_at", "updated_at", "file_count", "total_bytes",
) + _TASK_FIELDS
_WATCH_POLICY_FIELDS = frozenset({
    "enabled",
    "on_outcomes", "min_outcomes", "on_schedule", "schedule_interval_minutes",
    "cooldown_minutes", "max_gpu_hours",
})
_FILE_KEYS = ("id", "kind", "name", "size_bytes", "content_type", "status", "created_via", "created_at", "uploaded_at")
_RUN_KEYS = (
    "id", "task_id", "task_name", "status", "stage", "progress", "message", "profile",
    "max_gpu_hours", "cancel_requested", "model_id", "parent_run_id", "trigger", "trigger_note",
    "evaluation_score", "beats_champion", "created_via", "created_by", "created_at",
    "started_at", "finished_at", "updated_at",
)
_RESULT_KEYS = (
    "verdict", "policy_score", "baseline_score", "difference", "margin", "scenarios", "gpu_hours", "cpu_hours", "reason",
)
_METRICS_INT_KEYS = ("iteration", "total_iterations", "round", "total_rounds", "episodes", "steps")
_METRICS_NONNEG_NUM_KEYS = ("wall_seconds", "episodes_per_sec", "eta_seconds", "gpu_hours_used", "cpu_hours_used")
_HISTORY_INT_KEYS = ("step", "round", "episodes")
_HISTORY_NONNEG_NUM_KEYS = ("elapsed_seconds", "episodes_per_sec", "margin")
_HISTORY_NUM_KEYS = ("policy_score", "baseline_score", "selection_score", "difference")
_EVENT_KINDS = ("stage", "eval", "checkpoint", "status")
_CHECKPOINT_NAME = re.compile(r"[A-Za-z0-9._-]+")
_INTERNAL = re.compile(
    r"(?<![a-z0-9])(?:devices?|algorithms?|optimizers?|optimisers?|(?:rollout[_ -]?)?precision|"
    r"lanes?\.so|experience\.cpp|review\.json|lane[_ -]?dir|cuda|nvcc|nccl|nvfp4|bf16|fp32|fp64|"
    r"ppo|v[-_ ]?trace|mcts|adamw?|muon|rl_multi_agent|model[-_ ]rollouts|replay[-_ ]batches|"
    r"world[-_ ]model|world_revision|world_policy|reviewed[-_ ]lanes|source_sha256|module_sha256|"
    r"all[-_ ]?reduce|lane[-_ ]module|run\.yaml|experience\.so|spine-engine|gpu_vectorized|"
    r"cpu_vectorized|max_policy_lag|snapshot_every|promote_score|demote_score|revisit_every|"
    r"world_mode|multi[-_ ]agent|policy network|grader|simulator|harness|rollouts?)"
    r"(?![a-z0-9])|(?:^|\s)~(?:\s|$)",
    re.I,
)
_LOCAL_PATH = re.compile(r"\\|(?:^|[\s:='\"(\x60\[{<>,|*“‘])(?:~|\.\.?)?/[^\s/]|file://", re.I)
_SESSION_ID_PATTERN = re.compile(r"[A-Za-z0-9._:-]{1,64}")
_FEEDBACK_KEYS = frozenset({"prev_reward", "prev_trial_done", "trial_idx", "trial_tick", "prev_action"})


def _contains_internal(value: str) -> bool:
    text = unicodedata.normalize("NFKC", value)
    return bool(_INTERNAL.search(text) or _LOCAL_PATH.search(text))


def _public_text(value: Any) -> bool:
    return (isinstance(value, str) and bool(value.strip()) and not _contains_internal(value)
            and not any(ch in "/\\" for ch in unicodedata.normalize("NFKC", value))
            and not any(unicodedata.category(ch).startswith("C") for ch in value))


def _public_validation_detail(value: Any) -> bool:
    return _opaque_is_safe_public_text(value, limit=500, allow_newlines=False)


def _validate_session_id(value: Any) -> str:
    if not isinstance(value, str) or not _SESSION_ID_PATTERN.fullmatch(value):
        raise SpineError(
            "session_id must be 1 to 64 ASCII characters (letters, digits, '.', '_', ':', or '-')"
        )
    return value


def _validate_feedback(raw: Any) -> Dict[str, Any]:
    if not isinstance(raw, Mapping):
        raise SpineError("feedback must be a mapping")
    unknown = sorted(str(k) for k in raw if k not in _FEEDBACK_KEYS)
    if unknown:
        raise SpineError(f"unknown feedback field(s): {', '.join(unknown)}")
    clean: Dict[str, Any] = {}
    for key, val in raw.items():
        if val is None:
            continue
        if key == "prev_reward":
            if type(val) not in (int, float) or not math.isfinite(float(val)):
                raise SpineError("feedback.prev_reward must be a finite number")
            clean[key] = float(val)
        elif key == "prev_trial_done":
            if type(val) is not bool:
                raise SpineError("feedback.prev_trial_done must be a boolean")
            clean[key] = val
        elif key == "trial_idx":
            if type(val) is not int or not (0 <= val <= 7):
                raise SpineError("feedback.trial_idx must be an integer between 0 and 7")
            clean[key] = val
        elif key == "trial_tick":
            if type(val) is not int or not (0 <= val <= 4096):
                raise SpineError("feedback.trial_tick must be an integer between 0 and 4096")
            clean[key] = val
        elif key == "prev_action":
            if not isinstance(val, Mapping):
                raise SpineError("feedback.prev_action must be a mapping")
            clean[key] = dict(val)
    return clean


def _valid_brief(value: Any) -> bool:
    return (isinstance(value, str) and 0 < len(value) <= 4000 and bool(value.strip())
            and all(unicodedata.category(ch) != "Cc" or ch in "\n\t"
                    for ch in value.replace("\r\n", "\n").strip()))


_PROJECT_PATTERN = re.compile(r"[a-zA-Z0-9][a-zA-Z0-9._/-]{0,119}")


def _validate_project(value: Any) -> str:
    if not isinstance(value, str):
        raise SpineError("project must be a string")
    cleaned = value.strip()
    if (
        not cleaned
        or len(cleaned) > 120
        or cleaned.startswith("/")
        or cleaned.endswith("/")
        or "\\" in cleaned
        or any(seg == ".." for seg in cleaned.split("/"))
        or not _PROJECT_PATTERN.fullmatch(cleaned)
    ):
        raise SpineError(
            "project must be 1 to 120 characters starting with a letter or digit "
            "(letters, digits, '.', '_', '-', '/'), without '..' segments or edge slashes"
        )
    return cleaned


def _fields(value: Any, keys: Iterable[str]) -> Dict[str, Any]:
    if not isinstance(value, dict):
        return {}
    return {k: value[k] for k in keys if k in value and not isinstance(value[k], (list, dict))}


def _check_gpu_hours(value: Union[int, float, Decimal, str]) -> str:
    try:
        hours = Decimal(str(value))
    except ArithmeticError:
        hours = Decimal(0)
    exp = hours.as_tuple().exponent
    if not hours.is_finite() or hours <= 0 or hours > 1000 or not isinstance(exp, int) or -exp > 4:
        raise SpineError("max_gpu_hours is a number above 0 and at most 1000, with at most four decimals")
    return str(hours)


def _public_task(value: Dict[str, Any]) -> Dict[str, Any]:
    task = _fields(value, _TASK_KEYS)
    if "files" in value:
        task["files"] = [_fields(row, _FILE_KEYS) for row in value["files"]]
    return task


def _nonneg_int(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool) and value >= 0


def _finite_num(value: Any) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool) and math.isfinite(value)


def _nonneg_num(value: Any) -> bool:
    return _finite_num(value) and value >= 0


def _valid_checkpoint_name(value: Any) -> bool:
    return (isinstance(value, str) and 0 < len(value) <= 128 and value not in (".", "..")
            and bool(_CHECKPOINT_NAME.fullmatch(value)) and _public_text(value))


def _public_metrics(value: Dict[str, Any]) -> Dict[str, Any]:
    clean: Dict[str, Any] = {}
    for key in _METRICS_INT_KEYS:
        if key in value and _nonneg_int(value[key]):
            clean[key] = value[key]
    for key in _METRICS_NONNEG_NUM_KEYS:
        if key in value and _nonneg_num(value[key]):
            clean[key] = value[key]
    if "best" in value:
        best = value["best"]
        if isinstance(best, dict):
            clean_best: Dict[str, Any] = {}
            for key in ("round", "step"):
                if key in best and _nonneg_int(best[key]):
                    clean_best[key] = best[key]
            for key in ("score", "difference"):
                if key in best and _finite_num(best[key]):
                    clean_best[key] = best[key]
            if clean_best:
                clean["best"] = clean_best
        elif best is None:
            clean["best"] = None
    if isinstance(value.get("history"), list):
        points: List[Dict[str, Any]] = []
        for row in value["history"]:
            if not isinstance(row, dict):
                continue
            point: Dict[str, Any] = {}
            for key in _HISTORY_INT_KEYS:
                if key in row and _nonneg_int(row[key]):
                    point[key] = row[key]
            for key in _HISTORY_NONNEG_NUM_KEYS:
                if key in row and _nonneg_num(row[key]):
                    point[key] = row[key]
            for key in _HISTORY_NUM_KEYS:
                if key in row and _finite_num(row[key]):
                    point[key] = row[key]
            if point:
                points.append(point)
        clean["history"] = points
    if isinstance(value.get("checkpoints"), list):
        checkpoints: List[Dict[str, Any]] = []
        for row in value["checkpoints"]:
            if not isinstance(row, dict):
                continue
            ckpt: Dict[str, Any] = {}
            if "name" in row and _valid_checkpoint_name(row["name"]):
                ckpt["name"] = row["name"]
            for key in ("round", "step"):
                if key in row and _nonneg_int(row[key]):
                    ckpt[key] = row[key]
            for key in ("score", "difference"):
                if key in row and _finite_num(row[key]):
                    ckpt[key] = row[key]
            if "best" in row and isinstance(row["best"], bool):
                ckpt["best"] = row["best"]
            if "at" in row and _public_text(row["at"]):
                ckpt["at"] = row["at"]
            if ckpt:
                checkpoints.append(ckpt)
        clean["checkpoints"] = checkpoints
    if isinstance(value.get("events"), list):
        events: List[Dict[str, Any]] = []
        for row in value["events"]:
            if not isinstance(row, dict) or not _public_text(row.get("message")):
                continue
            event: Dict[str, Any] = {"message": row["message"]}
            if "at" in row and _public_text(row["at"]):
                event["at"] = row["at"]
            if "elapsed_seconds" in row and _nonneg_num(row["elapsed_seconds"]):
                event["elapsed_seconds"] = row["elapsed_seconds"]
            if row.get("kind") in _EVENT_KINDS:
                event["kind"] = row["kind"]
            events.append(event)
        clean["events"] = events
    return clean


def _public_run(value: Dict[str, Any]) -> Dict[str, Any]:
    run = _fields(value, _RUN_KEYS)
    for key in ("message", "stage", "status", "profile"):
        if key in run and not _public_text(run[key]):
            run[key] = None
    if "stages" in value:
        run["stages"] = [_fields(step, ("stage", "at")) for step in value["stages"]
                         if isinstance(step, dict) and _public_text(step.get("stage")) and _public_text(step.get("at"))]
    result = value.get("result")
    if isinstance(result, dict):
        clean = _fields(result, _RESULT_KEYS)
        if isinstance(result.get("questions"), list):
            clean["questions"] = [q for q in result["questions"] if _public_text(q)]
        run["result"] = {k: v for k, v in clean.items() if not isinstance(v, str) or _public_text(v)}
    elif "result" in value:
        run["result"] = None
    metrics = value.get("metrics")
    if isinstance(metrics, dict):
        run["metrics"] = _public_metrics(metrics)
    elif "metrics" in value:
        run["metrics"] = None
    if "trigger_meta" in value:
        meta = value["trigger_meta"]
        if isinstance(meta, dict) or meta is None:
            run["trigger_meta"] = meta
    return run


_CONTENT_TYPES = {
    ".csv": "text/csv", ".tsv": "text/tab-separated-values", ".json": "application/json",
    ".jsonl": "application/x-ndjson", ".ndjson": "application/x-ndjson", ".txt": "text/plain",
    ".md": "text/markdown", ".pdf": "application/pdf", ".parquet": "application/vnd.apache.parquet",
    ".yaml": "application/yaml", ".yml": "application/yaml", ".markdown": "text/markdown",
    ".tab": "text/tab-separated-values", ".log": "text/plain", ".xml": "application/xml", ".html": "text/html",
    ".xlsx": "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ".xlsm": "application/vnd.ms-excel.sheet.macroenabled.12", ".xls": "application/vnd.ms-excel",
    ".docx": "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
}  # fmt: skip


def _segment(value: str) -> str:
    return urllib.parse.quote(str(value), safe="")


_PUBLIC_DECISION_FIELDS = (
    "model", "decision_id", "action", "confidence", "alternatives",
    "policy_top", "value", "agrees_with_taken", "latency_ms",
)
_PUBLIC_CANDIDATE_FIELDS = ("action", "probability", "prob")


def _metadata(value: Any, keys: Iterable[str]) -> Dict[str, Any]:
    return {k: v for k, v in _fields(value, keys).items()
            if not isinstance(v, str) or _public_text(v)}


def _safe_schema(value: Any) -> bool:
    if isinstance(value, dict):
        return all(not _contains_internal(k) and _safe_schema(v) for k, v in value.items())
    if isinstance(value, list):
        return all(_safe_schema(v) for v in value)
    return not isinstance(value, str) or not _contains_internal(value)


def _public_model(value: Dict[str, Any]) -> Dict[str, Any]:
    out = _metadata(value, ("id", "run_id", "size_bytes", "created_by", "created_at"))
    out.update(_fields(value, ("name", "task_name")))
    for key, allowed in (
        ("training", ("seconds", "practice_episodes", "steps", "gpu_hours", "cpu_hours")),
        ("evaluation", ("verdict", "policy_score", "baseline_score", "difference", "margin", "scenarios")),
        ("serving", ("status", "since", "decisions", "last_decision_at", "chat", "latency_tier", "stateful")),
    ):
        if key in value:
            sub = _metadata(value[key], allowed)
            if key == "serving" and "stateful" in sub and type(sub["stateful"]) is not bool:
                sub.pop("stateful")
            out[key] = sub
    for key in ("input_schema", "output_schema"):
        if key in value:
            schema = value[key]
            out[key] = schema if isinstance(schema, dict) and _safe_schema(schema) else None
    return out


def _public_answer(value: Dict[str, Any]) -> Dict[str, Any]:
    out = _metadata(value, ("id", "object", "created", "model"))
    if "decision" in value:
        out["decision"] = _public_decision(value["decision"]) if isinstance(value["decision"], dict) else None
    out["choices"] = []
    for row in value.get("choices") or []:
        if not isinstance(row, dict) or not isinstance(row.get("message"), dict):
            continue
        choice = _metadata(row, ("index", "finish_reason"))
        content = row["message"].get("content")
        if not isinstance(content, str) or _contains_internal(content):
            content = "The model gave no answer."
        choice["message"] = {"role": "assistant", "content": content}
        out["choices"].append(choice)
    return out


def _public_decision(value: Any) -> Any:
    if not isinstance(value, dict):
        return None
    clean: Dict[str, Any] = {}
    for key in _PUBLIC_DECISION_FIELDS:
        if key not in value:
            continue
        item = value[key]
        # The action follows the caller's schema. All metadata has a known type.
        if item is None or key == "action":
            clean[key] = item
        elif key in ("alternatives", "policy_top"):
            clean[key] = [
                {k: entry[k] for k in _PUBLIC_CANDIDATE_FIELDS if k in entry
                 and (k == "action" or entry[k] is None or type(entry[k]) in (int, float))}
                for entry in item if isinstance(entry, dict) and "action" in entry
            ] if isinstance(item, list) else None
        elif key in ("decision_id", "model") and _public_text(item):
            clean[key] = item
        elif key == "agrees_with_taken" and isinstance(item, bool):
            clean[key] = item
        elif key in ("confidence", "value", "latency_ms") and type(item) in (int, float):
            clean[key] = item
    return clean


def _plain_name(name: Any) -> bool:
    return (
        isinstance(name, str)
        and name not in ("", ".", "..")
        and not name.startswith(".")
        and "/" not in name
        and "\\" not in name
        and all(ord(c) >= 32 for c in name)
    )


def _local_file(path: str) -> int:
    if not os.path.isfile(path):
        raise SpineError(f"{path} is not a file")
    size = os.path.getsize(path)
    if size == 0:
        raise SpineError(f"{path} is empty")
    return size


def _content_type(name: str) -> str:
    return _CONTENT_TYPES.get(os.path.splitext(name)[1].lower(), "application/octet-stream")


def _safe_link(url: str) -> None:
    """A storage link is https, or http on this machine: it carries its own permission."""
    parts = urllib.parse.urlsplit(url)
    if parts.scheme == "https" and parts.hostname:
        return
    if parts.scheme == "http" and parts.hostname in _LOCAL_HOSTS:
        return
    raise SpineError("The server sent a storage link that is not safe to use")


def _detail(body: bytes) -> Optional[str]:
    try:
        detail = json.loads(body).get("detail")
    except (ValueError, AttributeError):
        return None
    if isinstance(detail, str):
        return detail
    return json.dumps(detail) if detail is not None else None
