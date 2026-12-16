"""A small client for the account side of the Spine API.

It answers the first questions a program has: does my key work, whose is it,
what is the balance, what does GPU time cost, what did I use; it creates
tasks, starts and follows training runs, serves models and asks them, and
manages checkpoints and session traces. Low-level training and sampling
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
import shutil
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
            if path.startswith(("/v1/worlds", "/v1/tasks", "/v1/runs", "/v1/models", "/v1/chat")) \
                    and not _public_text(detail):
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

    # -- tasks -------------------------------------------------------------

    def worlds(self) -> List[Dict[str, str]]:
        """List available worlds. Pass the selected id as world_id on a task or a run."""
        return [
            {key: row[key] for key in ("id", "name", "description")}
            for row in self._get("/v1/worlds").get("worlds", [])
            if isinstance(row, dict) and _valid_world(row.get("id"))
            and _public_text(row.get("name")) and _public_text(row.get("description"))
        ]

    def tasks(self) -> List[Dict[str, Any]]:
        """Return the organization's tasks, newest first: the same tasks the console shows."""
        return [_public_task(row) for row in self._get("/v1/tasks").get("tasks", [])]

    def task(self, task_id: str) -> Dict[str, Any]:
        """Return one task with its ``files``."""
        return _public_task(self._get(f"/v1/tasks/{_segment(task_id)}"))

    def create_task(
        self,
        goal: Optional[str] = None,
        *,
        prompt: Optional[str] = None,
        world_id: Optional[str] = None,
        name: Optional[str] = None,
        success: Optional[str] = None,
        current_method: Optional[str] = None,
        constraints: Optional[str] = None,
        instructions: Optional[str] = None,
        data: Iterable[PathLike] = (),
        knowledge: Iterable[PathLike] = (),
    ) -> Dict[str, Any]:
        """Create a task and upload its files. Returns the task with its ``files``.

        ``data`` are records to learn from, ``knowledge`` documents that explain
        the work. Every file is checked before anything is created.
        """
        if (goal is None) == (prompt is None) or not _valid_brief(goal if prompt is None else prompt):
            raise SpineError("Give a prompt or a goal")
        if world_id is not None and not _valid_world(world_id):
            raise SpineError("Choose a listed world")
        files = [(os.fspath(p), "data") for p in data] + [(os.fspath(p), "knowledge") for p in knowledge]
        for path, _ in files:
            _local_file(path)
        fields = {
            "prompt": prompt, "world_id": world_id,
            "name": name, "goal": goal, "success": success, "current_method": current_method,
            "constraints": constraints, "instructions": instructions,
        }  # fmt: skip
        task = self._request("POST", "/v1/tasks", body={k: v for k, v in fields.items() if v is not None})
        for path, kind in files:
            self.upload_file(task["id"], path, kind=kind)
        return self.task(task["id"]) if files else _public_task(task)

    def update_task(self, task_id: str, **fields: Optional[str]) -> Dict[str, Any]:
        """Change a task's text. A field given as ``None`` or ``""`` is cleared."""
        unknown = set(fields) - set(_TASK_FIELDS)
        if unknown:
            names = ", ".join(sorted(unknown))
            raise SpineError(f"A task has no {names}" if _public_text(names) else "Unknown task field")
        if "prompt" in fields and ("goal" in fields or not _valid_brief(fields["prompt"])):
            raise SpineError("Give a prompt or a goal")
        if "world_id" in fields:
            if fields["world_id"] == "":
                fields["world_id"] = None
            if fields["world_id"] is not None and not _valid_world(fields["world_id"]):
                raise SpineError("Choose a listed world")
        return _public_task(self._request("PATCH", f"/v1/tasks/{_segment(task_id)}", body=fields))

    def delete_task(self, task_id: str) -> None:
        """Delete a task and its files. This cannot be undone."""
        self._request("DELETE", f"/v1/tasks/{_segment(task_id)}")

    def upload_file(
        self, task_id: str, path: PathLike, *, kind: str = "data", name: Optional[str] = None
    ) -> Dict[str, Any]:
        """Upload one file to a task and return its record.

        The file goes straight to storage through a signed link, which never
        receives the API key. A failed upload leaves nothing reserved.
        """
        path = os.fspath(path)
        size = _local_file(path)
        name = name or os.path.basename(path)
        base = f"/v1/tasks/{_segment(task_id)}/files"
        reserved = self._request(
            "POST", base,
            body={"name": name, "kind": kind, "size_bytes": size, "content_type": _content_type(name)},
        )  # fmt: skip
        file_id = reserved["file"]["id"]
        try:
            upload = reserved["upload"]
            _safe_link(upload["url"])
            headers = {k: v for k, v in upload["headers"].items() if k.lower() != "content-length"}
            with open(path, "rb") as source:
                request = urllib.request.Request(upload["url"], data=source, headers=headers, method="PUT")
                request.add_header("Content-Length", str(size))
                with self._opener.open(request, timeout=max(self.timeout, 600.0)):
                    pass
            return self._request("POST", f"{base}/{_segment(file_id)}/complete")
        except Exception as error:
            try:
                self._request("DELETE", f"{base}/{_segment(file_id)}")
            except SpineError:
                pass
            if isinstance(error, SpineError):
                raise
            raise APIError(f"Could not upload {name}: {error}") from None

    def delete_file(self, task_id: str, file_id: str) -> None:
        """Delete one file of a task."""
        self._request("DELETE", f"/v1/tasks/{_segment(task_id)}/files/{_segment(file_id)}")

    def download_task(self, task_id: str, directory: PathLike, *, overwrite: bool = False) -> str:
        """Write a task to ``directory`` as ``task.json``, ``data/`` and ``knowledge/``.

        Refuses a directory that already has something in it unless
        ``overwrite`` is set. Returns the directory.
        """
        directory = os.fspath(directory)
        if os.path.isdir(directory) and os.listdir(directory) and not overwrite:
            raise SpineError(f"{directory} is not empty; pass overwrite=True to write into it")
        task = self.task(task_id)
        files = [f for f in task.get("files", []) if f.get("status") == "ready"]
        for record in files:
            if record.get("kind") not in ("data", "knowledge") or not _plain_name(record.get("name")):
                raise SpineError("The server named a file that cannot be written here; nothing was written")
        os.makedirs(directory, exist_ok=True)
        listed: Dict[str, List[str]] = {"data": [], "knowledge": []}
        for record in files:
            link = self._get(f"/v1/tasks/{_segment(task_id)}/files/{_segment(record['id'])}/download")
            _safe_link(link["url"])
            folder = os.path.join(directory, record["kind"])
            os.makedirs(folder, exist_ok=True)
            target = os.path.join(folder, record["name"])
            try:
                with self._opener.open(link["url"], timeout=max(self.timeout, 600.0)) as source:
                    with open(target, "wb") as out:
                        while True:
                            chunk = source.read(1 << 20)
                            if not chunk:
                                break
                            out.write(chunk)
            except (urllib.error.URLError, OSError) as error:
                raise APIError(f"Could not download {record['name']}: {error}") from None
            if os.path.getsize(target) != record["size_bytes"]:
                raise APIError(f"{record['name']} did not arrive whole")
            listed[record["kind"]].append(f"{record['kind']}/{record['name']}")
        described = {k: task[k] for k in _TASK_FIELDS if k != "name" and task.get(k)}
        if "prompt" in described and described.get("goal") == described["prompt"]:
            described.pop("goal")
        described.update({k: v for k, v in listed.items() if v})
        described["source"] = {"task_id": task["id"], "name": task["name"], "api": self.base_url}
        with open(os.path.join(directory, "task.json"), "w", encoding="utf-8") as out:
            json.dump(described, out, indent=1, ensure_ascii=False)
            out.write("\n")
        return directory

    def _upload_import_result(
        self, task_id: str, result: ImportResult, *, include_summary: bool = True
    ) -> ImportResult:
        with tempfile.TemporaryDirectory() as tmp:
            data_path = os.path.join(tmp, result.data_filename)
            with open(data_path, "w", encoding="utf-8") as handle:
                handle.write(serialize_jsonl(result.records))
            uploaded = [self.upload_file(task_id, data_path, kind="data", name=result.data_filename)]
            if include_summary:
                summary_path = os.path.join(tmp, result.summary_filename)
                with open(summary_path, "w", encoding="utf-8") as handle:
                    handle.write(result.summary_markdown)
                uploaded.append(
                    self.upload_file(task_id, summary_path, kind="knowledge", name=result.summary_filename)
                )
        result.files = uploaded
        return result

    def import_langfuse(
        self,
        task_id: str,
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
        """Pull traces, spans and scores from Langfuse and upload them to a task."""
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
        return self._upload_import_result(task_id, result, include_summary=include_summary)

    def import_langsmith(
        self,
        task_id: str,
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
        """Pull root runs, child spans and feedback from LangSmith and upload them to a task."""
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
        return self._upload_import_result(task_id, result, include_summary=include_summary)

    def import_huggingface(
        self,
        task_id: str,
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
        """Import rows from a Hugging Face Hub dataset split and upload them to a task."""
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
        return self._upload_import_result(task_id, result, include_summary=include_summary)

    # -- training runs -----------------------------------------------------

    def runs(self, task_id: Optional[str] = None) -> List[Dict[str, Any]]:
        """Return the organization's training runs, newest first, or those of one task."""
        query = {"task_id": task_id} if task_id else None
        return [_public_run(row) for row in self._get("/v1/runs", query).get("runs", [])]

    def training_open(self) -> bool:
        """Whether a run can be started now."""
        return bool(self._get("/v1/runs").get("training_open"))

    def start_run(
        self, task_id: str, max_gpu_hours: Union[int, float, str, Decimal], *,
        profile: str = "balanced",
        world_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        """Start training a task, within at most ``max_gpu_hours`` GPU-hours.

        ``profile`` trades speed against thoroughness: ``fast``, ``balanced``
        (the default) or ``thorough``.
        """
        try:
            hours = Decimal(str(max_gpu_hours))
        except ArithmeticError:
            hours = Decimal(0)
        if not hours.is_finite() or hours <= 0 or hours > 1000 or -hours.as_tuple().exponent > 4:
            raise SpineError("max_gpu_hours is a number above 0 and at most 1000, with at most four decimals")
        if profile not in ("fast", "balanced", "thorough"):
            raise SpineError("profile must be fast, balanced or thorough")
        payload = {"task_id": task_id, "max_gpu_hours": str(hours)}
        if profile != "balanced":
            payload["profile"] = profile
        if world_id is not None:
            if not _valid_world(world_id):
                raise SpineError("Choose a listed world")
            payload["world_id"] = world_id
        return _public_run(self._request("POST", "/v1/runs", body=payload))

    def run(self, run_id: str) -> Dict[str, Any]:
        """Return one run: its ``status``, ``stage``, ``progress`` (0 to 100), ``message`` and ``result``."""
        return _public_run(self._get(f"/v1/runs/{_segment(run_id)}"))

    def cancel_run(self, run_id: str) -> Dict[str, Any]:
        """Stop a run. A queued run is cancelled at once; a running one stops at its next step."""
        return _public_run(self._request("POST", f"/v1/runs/{_segment(run_id)}/cancel"))

    def wait_run(
        self,
        run_id: str,
        *,
        interval: float = 3.0,
        timeout: Optional[float] = None,
        on_progress: Optional[Callable[[Dict[str, Any]], None]] = None,
    ) -> Dict[str, Any]:
        """Follow a run until it ends and return it.

        ``on_progress`` is called with the run each time its status, stage,
        progress or message changes. The returned run's ``status`` is
        ``succeeded``, ``failed`` or ``cancelled``; a failed run is returned,
        not raised. Raises :class:`SpineError` when ``timeout`` seconds pass
        first; the run itself goes on.
        """
        deadline = None if timeout is None else time.monotonic() + timeout
        seen = None
        while True:
            run = self.run(run_id)
            metrics = run.get("metrics")
            metric_key = (
                (metrics.get("iteration"), metrics.get("round"), len(metrics.get("history", [])))
                if isinstance(metrics, dict)
                else None
            )
            now = (run.get("status"), run.get("stage"), run.get("progress"), run.get("message"), metric_key)
            if now != seen and on_progress is not None:
                on_progress(run)
            seen = now
            if run.get("status") in ("succeeded", "failed", "cancelled"):
                return run
            if deadline is not None and time.monotonic() >= deadline:
                raise SpineError(f"Run {run_id} did not end within {timeout} seconds; it is still going")
            time.sleep(max(0.2, interval))

    # -- models ------------------------------------------------------------

    def models(self, served: bool = False) -> List[Dict[str, Any]]:
        """Return the models your organization's runs trained, newest first.

        With ``served=True``, only those that are served now or are starting or stopping.
        """
        models = [_public_model(row) for row in self._get("/v1/models").get("models", [])]
        if served:
            models = [m for m in models if (m.get("serving") or {}).get("status") in ("on", "starting", "stopping")]
        return models

    def serving_open(self) -> bool:
        """Whether a model can be served now."""
        return bool(self._get("/v1/models").get("serving_open"))

    def model(self, model_id: str) -> Dict[str, Any]:
        """Return one model.

        ``training`` says how long it trained and on how much practice,
        ``evaluation`` how it did against the current method on scenarios it
        never trained on, ``input_schema`` and ``output_schema`` the form of a
        state and of a decision, and ``serving`` whether it answers now.
        """
        return _public_model(self._get(f"/v1/models/{_segment(model_id)}"))

    def rename_model(self, model_id: str, name: str) -> Dict[str, Any]:
        """Give a model another name."""
        return _public_model(self._request("PATCH", f"/v1/models/{_segment(model_id)}", body={"name": name}))

    def delete_model(self, model_id: str) -> None:
        """Delete a model permanently. A model that is served is stopped first."""
        self._request("DELETE", f"/v1/models/{_segment(model_id)}")

    def serve_model(
        self, model_id: str, *, latency_tier: Optional[str] = None,
    ) -> Dict[str, Any]:
        """Have a model served. It answers once ``serving["status"]`` is ``on``.

        ``latency_tier`` is ``standard`` (the default) or ``low-latency``. A
        model already served in another tier is stopped first.
        """
        if latency_tier not in (None, "standard", "low-latency"):
            raise SpineError("latency_tier must be standard or low-latency")
        body = {"latency_tier": latency_tier} if latency_tier == "low-latency" else None
        return _public_model(self._request("POST", f"/v1/models/{_segment(model_id)}/serve", body=body))

    def stop_model(self, model_id: str) -> Dict[str, Any]:
        """Stop serving a model."""
        return _public_model(self._request("POST", f"/v1/models/{_segment(model_id)}/stop"))

    def decide(
        self,
        model_id: str,
        state: Dict[str, Any],
        *,
        taken: Any = None,
        effort: Optional[str] = None,
    ) -> Dict[str, Any]:
        """Ask a served model what to do in ``state``. No language model is asked.

        Returns ``action``, ``confidence`` (0 to 1), ``alternatives`` and
        ``policy_top`` (the actions it weighed, each with a ``probability``),
        ``value`` (the outcome it expects), ``decision_id`` (to report the
        outcome against with :meth:`report_outcome`) and, when reported,
        ``latency_ms``. With ``taken``, what your own system did in this state,
        the answer also carries ``agrees_with_taken``. ``effort`` is ``fast``,
        ``standard`` (the default) or ``deep``.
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
        return self._request("POST", "/v1/outcomes", body=body)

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

    # -- checkpoints and sessions ------------------------------------------
    #
    # These call the training engine's side of the API, the proposal in
    # docs/api.md (part 2), as the ``spine checkpoint``, ``spine session`` and
    # ``spine billing checkpoint-storage`` commands do. Until the server offers
    # it they raise APIError with status 404.

    def checkpoints(self, run_id: Optional[str] = None, *, limit: Optional[int] = 100) -> List[Dict[str, Any]]:
        """Checkpoints, as ``spine checkpoint list`` shows them.

        With ``run_id``, every checkpoint of that run, oldest first. Without,
        the newest ``limit`` across all runs (``None`` for all of them).
        """
        if run_id is not None:
            answer = self._get(f"/v1/training_runs/{_segment(run_id)}/checkpoints")
            return [_public_checkpoint(c) for c in (answer.get("checkpoints") or [])]
        if limit is not None and (isinstance(limit, bool) or not isinstance(limit, int) or limit < 1):
            raise SpineError("limit is a whole number of at least 1, or None for every checkpoint")
        found: List[Dict[str, Any]] = []
        while limit is None or len(found) < limit:
            page = 1000 if limit is None else min(1000, limit - len(found))
            answer = self._get("/v1/checkpoints", {"limit": str(page), "offset": str(len(found))})
            batch = [_public_checkpoint(c) for c in (answer.get("checkpoints") or [])]
            found.extend(batch)
            total = (answer.get("cursor") or {}).get("total_count")
            # Without a cursor the answer is taken to be complete.
            if not batch or not isinstance(total, int) or len(found) >= total:
                break
        return found if limit is None else found[:limit]

    def checkpoint(self, path: str) -> Dict[str, Any]:
        """One checkpoint, from its ``spine://<run-id>/<kind>/<name>`` path."""
        return _public_checkpoint(self._get(_checkpoint_route(path)))

    def delete_checkpoint(self, path: str) -> None:
        """Delete a checkpoint. This cannot be undone."""
        self._request("DELETE", _checkpoint_route(path))

    def publish_checkpoint(self, path: str) -> None:
        """Make a checkpoint usable by anyone who has its path."""
        self._request("POST", _checkpoint_route(path) + "/publish")

    def unpublish_checkpoint(self, path: str) -> None:
        """Make a published checkpoint private again."""
        self._request("DELETE", _checkpoint_route(path) + "/publish")

    def set_checkpoint_ttl(self, path: str, ttl_seconds: Optional[int]) -> None:
        """Delete a checkpoint ``ttl_seconds`` from now, or never with ``None``."""
        if ttl_seconds is not None and (
            isinstance(ttl_seconds, bool) or not isinstance(ttl_seconds, int) or ttl_seconds < 1
        ):
            raise SpineError("ttl_seconds is a whole number of at least 1, or None to keep the checkpoint")
        self._request("PUT", _checkpoint_route(path) + "/ttl", body={"ttl_seconds": ttl_seconds})

    def download_checkpoint(
        self,
        path: str,
        directory: Optional[PathLike] = None,
        *,
        overwrite: bool = False,
        interval: float = 2.0,
        timeout: float = 900.0,
    ) -> str:
        """Download a checkpoint's files into ``directory`` and return it.

        The directory defaults to ``<run-id>_<kind>_<name>`` here. The server
        may take a while to prepare the files; this waits up to ``timeout``
        seconds. File paths that would land outside the directory are refused
        before anything is written, and a failed download leaves nothing behind.
        """
        run_id, kind, name = _checkpoint_parts(path)
        route = _checkpoint_route(path)
        directory = os.fspath(directory) if directory is not None else f"{run_id}_{kind}_{name}"
        if os.path.isdir(directory) and os.listdir(directory) and not overwrite:
            raise SpineError(f"{directory} is not empty; pass overwrite=True to write into it")
        manifest = self._wait_job(route + "/files", "the checkpoint files", interval, timeout)
        files = manifest.get("files")
        if not isinstance(files, list):
            raise APIError("The Spine API sent a checkpoint file list without files")
        planned = []
        for record in files:
            parts = _safe_relative(record.get("path") if isinstance(record, dict) else None)
            _safe_link(record.get("url", ""))
            planned.append((record, parts))
        made = not os.path.isdir(directory)
        written: List[str] = []
        try:
            os.makedirs(directory, exist_ok=True)
            for record, parts in planned:
                if _expires_soon(manifest.get("expires_at")):
                    manifest = self._wait_job(route + "/files", "the checkpoint files", interval, timeout)
                    fresh = {f.get("path"): f for f in manifest.get("files") or [] if isinstance(f, dict)}
                    record = fresh.get(record["path"], record)
                    _safe_link(record.get("url", ""))
                target = os.path.join(directory, *parts)
                os.makedirs(os.path.dirname(target), exist_ok=True)
                _fetch(record["url"], target, record.get("size_bytes"), max(self.timeout, 600.0))
                written.append(target)
        except BaseException:
            for target in written:
                try:
                    os.remove(target)
                except OSError:
                    pass
            if made:
                shutil.rmtree(directory, ignore_errors=True)
            raise
        return directory

    def checkpoint_storage(self) -> Dict[str, Any]:
        """How much storage the organization's checkpoints take, one row per owner.

        Returns ``{"as_of": ..., "rows": [{"user_email", "checkpoint_count", "size_bytes", ...}]}``.
        """
        return self._get("/v1/checkpoints/storage")

    def export_trace(
        self,
        session_id: str,
        path: Optional[PathLike] = None,
        *,
        url_only: bool = False,
        interval: float = 2.0,
        timeout: float = 900.0,
    ) -> str:
        """Export the timeline of a session as a trace file and return where it went.

        The file goes to ``path``, by default ``<session-id>.trace`` here. With
        ``url_only`` nothing is downloaded and the link is returned instead.
        """
        if not isinstance(session_id, str) or not session_id.strip():
            raise SpineError("The session ID must not be empty")
        if path is None and not url_only and not _plain_id(session_id):
            raise SpineError("This session ID cannot be a file name; pass a path")
        answer = self._wait_job(
            f"/v1/sessions/{_segment(session_id)}/trace_export", "the trace export", interval, timeout
        )
        url = answer.get("url")
        if not isinstance(url, str) or not url:
            raise APIError("The trace export is ready but carries no link")
        _safe_link(url)
        if url_only:
            return url
        target = os.fspath(path) if path is not None else f"{session_id}.trace"
        parent = os.path.dirname(target)
        if parent:
            os.makedirs(parent, exist_ok=True)
        _fetch(url, target, None, max(self.timeout, 600.0))
        return target

    def _wait_job(self, path: str, what: str, interval: float, timeout: float) -> Dict[str, Any]:
        """Ask for a job the server prepares until it is ready, and return its answer."""
        deadline = time.monotonic() + timeout
        while True:
            answer = self._get(path)
            status = answer.get("status") if isinstance(answer, dict) else None
            if status == "ready":
                return answer
            if status == "failed":
                raise APIError(f"The server could not prepare {what}: {answer.get('error') or 'it gave no reason'}")
            if status != "pending":
                raise APIError(f"The Spine API sent an unknown state for {what}: {status!r}")
            if time.monotonic() >= deadline:
                raise SpineError(f"{what[0].upper()}{what[1:]} was not ready within {timeout} seconds")
            time.sleep(max(0.2, interval))



PathLike = Union[str, "os.PathLike[str]"]
_TASK_FIELDS = ("name", "goal", "prompt", "world_id", "success", "current_method", "constraints", "instructions")
_TASK_KEYS = ("id", "created_via", "created_by", "created_at", "updated_at", "file_count", "total_bytes") + _TASK_FIELDS
_FILE_KEYS = ("id", "kind", "name", "size_bytes", "content_type", "status", "created_via", "created_at", "uploaded_at")
_RUN_KEYS = (
    "id", "task_id", "task_name", "world_id", "status", "stage", "progress", "message", "profile",
    "max_gpu_hours", "cancel_requested", "model_id", "created_via", "created_by", "created_at",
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


def _contains_internal(value: str) -> bool:
    text = unicodedata.normalize("NFKC", value)
    return bool(_INTERNAL.search(text) or _LOCAL_PATH.search(text))


def _public_text(value: Any) -> bool:
    return (isinstance(value, str) and bool(value.strip()) and not _contains_internal(value)
            and not any(ch in "/\\" for ch in unicodedata.normalize("NFKC", value))
            and not any(unicodedata.category(ch).startswith("C") for ch in value))


def _valid_brief(value: Any) -> bool:
    return (isinstance(value, str) and 0 < len(value) <= 4000 and bool(value.strip())
            and all(unicodedata.category(ch) != "Cc" or ch in "\n\t"
                    for ch in value.replace("\r\n", "\n").strip()))


def _valid_world(value: Any) -> bool:
    return _public_text(value) and bool(re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", value))


def _fields(value: Any, keys: Iterable[str]) -> Dict[str, Any]:
    if not isinstance(value, dict):
        return {}
    return {k: value[k] for k in keys if k in value and not isinstance(value[k], (list, dict))
            and (k != "world_id" or value[k] is None or _valid_world(value[k]))}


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


def progress_bar(run: Dict[str, Any], width: int = 24) -> str:
    """One line for a run, as ``spine run watch`` draws it: ``[######------]  25%  Training``."""
    percent = max(0, min(100, int(run.get("progress") or 0)))
    filled = percent * width // 100
    label = str(run.get("stage") if run.get("status") == "running" else run.get("status") or "")
    return "[%s%s] %3d%%  %s" % ("#" * filled, "-" * (width - filled), percent, label.replace("_", " "))


def _segment(value: str) -> str:
    return urllib.parse.quote(str(value), safe="")


_PUBLIC_DECISION_FIELDS = (
    "model", "decision_id", "action", "confidence", "alternatives",
    "policy_top", "value", "agrees_with_taken", "latency_ms",
)
_PUBLIC_CANDIDATE_FIELDS = ("action", "probability", "prob")
_PUBLIC_CHECKPOINT_FIELDS = (
    "checkpoint_id", "checkpoint_type", "spine_path", "training_run_id",
    "created_at", "size_bytes", "public", "expires_at", "base_model",
)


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
        ("serving", ("status", "since", "decisions", "last_decision_at", "chat", "latency_tier")),
    ):
        if key in value:
            out[key] = _metadata(value[key], allowed)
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


def _public_checkpoint(value: Any) -> Any:
    if not isinstance(value, dict):
        return value
    return {k: value[k] for k in _PUBLIC_CHECKPOINT_FIELDS if k in value}


_CHECKPOINT_KINDS = ("weights", "sampler_weights")
_CHECKPOINT_PATH_HINT = (
    "A checkpoint path looks like spine://<run-id>/weights/<name> (training checkpoint) "
    "or spine://<run-id>/sampler_weights/<name> (serving checkpoint)."
)


def _plain_id(value: Any) -> bool:
    """A run ID, checkpoint name or session ID that can also be a file name."""
    return (
        isinstance(value, str)
        and value not in ("", ".", "..")
        and not any(c in "/\\" or c.isspace() or ord(c) < 32 or ord(c) == 127 for c in value)
    )


def _checkpoint_parts(path: Any) -> tuple:
    """``(run_id, kind, name)`` from ``spine://<run-id>/<kind>/<name>``, as the tool reads it."""
    if isinstance(path, str) and path.startswith("spine://"):
        parts = path[len("spine://"):].split("/")
        if len(parts) == 3 and parts[1] in _CHECKPOINT_KINDS and _plain_id(parts[0]) and _plain_id(parts[2]):
            return parts[0], parts[1], parts[2]
    raise SpineError(f"Invalid checkpoint path: {path}. {_CHECKPOINT_PATH_HINT}")


def _checkpoint_route(path: Any) -> str:
    run_id, kind, name = _checkpoint_parts(path)
    return f"/v1/training_runs/{_segment(run_id)}/checkpoints/{kind}/{_segment(name)}"


def _safe_relative(raw: Any) -> List[str]:
    """A file path from the server, as parts that stay inside the download directory."""
    parts = raw.split("/") if isinstance(raw, str) and raw else []
    if (
        not parts
        or "\\" in raw
        or "\0" in raw
        or any(part in ("", ".", "..") or ":" in part for part in parts)
    ):
        raise SpineError(f"Unsafe file path in the checkpoint: {raw!r}. Nothing was downloaded.")
    return parts


def _expires_soon(raw: Any) -> bool:
    """Whether download links run out in the next five minutes."""
    if not isinstance(raw, str):
        return False
    try:
        expires = datetime.fromisoformat(raw.replace("Z", "+00:00"))
    except ValueError:
        return False
    if expires.tzinfo is None:
        expires = expires.replace(tzinfo=timezone.utc)
    return (expires - datetime.now(timezone.utc)).total_seconds() < 300


def _fetch(url: str, target: str, size: Any, timeout: float) -> None:
    """Download a link that carries its own permission (no API key) into ``target``, whole or not at all."""
    partial = target + ".part"
    try:
        with urllib.request.urlopen(url, timeout=timeout) as source, open(partial, "wb") as out:
            while True:
                chunk = source.read(1 << 20)
                if not chunk:
                    break
                out.write(chunk)
        if isinstance(size, int) and not isinstance(size, bool) and os.path.getsize(partial) != size:
            raise APIError(f"{os.path.basename(target)} did not arrive whole")
        os.replace(partial, target)
    except (urllib.error.URLError, OSError) as error:
        raise APIError(f"Could not download {os.path.basename(target)}: {error}") from None
    finally:
        if os.path.exists(partial):
            os.remove(partial)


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
