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
import math
import os
import time
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass
from datetime import date, datetime, timezone
from decimal import Decimal
from typing import Any, Callable, Dict, Iterable, List, Optional, Union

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

    def tasks(self) -> List[Dict[str, Any]]:
        """Return the organization's tasks, newest first: the same tasks the console shows."""
        return list(self._get("/v1/tasks").get("tasks", []))

    def task(self, task_id: str) -> Dict[str, Any]:
        """Return one task with its ``files``."""
        return self._get(f"/v1/tasks/{_segment(task_id)}")

    def create_task(
        self,
        goal: str,
        *,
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
        files = [(os.fspath(p), "data") for p in data] + [(os.fspath(p), "knowledge") for p in knowledge]
        for path, _ in files:
            _local_file(path)
        fields = {
            "name": name, "goal": goal, "success": success, "current_method": current_method,
            "constraints": constraints, "instructions": instructions,
        }  # fmt: skip
        task = self._request("POST", "/v1/tasks", body={k: v for k, v in fields.items() if v is not None})
        for path, kind in files:
            self.upload_file(task["id"], path, kind=kind)
        return self.task(task["id"]) if files else task

    def update_task(self, task_id: str, **fields: Optional[str]) -> Dict[str, Any]:
        """Change a task's text. A field given as ``None`` or ``""`` is cleared."""
        unknown = set(fields) - set(_TASK_FIELDS)
        if unknown:
            raise SpineError(f"A task has no {', '.join(sorted(unknown))}; its text is {', '.join(_TASK_FIELDS)}")
        return self._request("PATCH", f"/v1/tasks/{_segment(task_id)}", body=fields)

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
        described.update({k: v for k, v in listed.items() if v})
        described["source"] = {"task_id": task["id"], "name": task["name"], "api": self.base_url}
        with open(os.path.join(directory, "task.json"), "w", encoding="utf-8") as out:
            json.dump(described, out, indent=1, ensure_ascii=False)
            out.write("\n")
        return directory

    # -- training runs -----------------------------------------------------

    def runs(self, task_id: Optional[str] = None) -> List[Dict[str, Any]]:
        """Return the organization's training runs, newest first, or those of one task."""
        query = {"task_id": task_id} if task_id else None
        return list(self._get("/v1/runs", query).get("runs", []))

    def training_open(self) -> bool:
        """Whether a run can be started now."""
        return bool(self._get("/v1/runs").get("training_open"))

    def start_run(
        self, task_id: str, max_gpu_hours: Union[int, float, str, Decimal], *,
        device: str = "auto", algorithm: str = "auto", optimizer: str = "auto",
        precision: str = "auto", rollout_precision: str = "auto",
    ) -> Dict[str, Any]:
        """Start training a task, within at most ``max_gpu_hours`` GPU-hours.

        ``optimizer`` is ``adam``, ``adamw`` or ``muon``; ``auto`` leaves it to the platform,
        which uses Adam.

        ``precision`` is the numbers the model trains in: ``fp32`` (what ``auto`` does),
        ``bf16`` (mixed precision on GPU tensor cores; fp32 on the CPU) or ``fp64`` (the
        reference). ``rollout_precision`` ``nvfp4`` plays the practice episodes in 4 bits on
        GPUs with FP4 tensor cores; not with ``ppo`` nor ``fp64``.
        """
        try:
            hours = Decimal(str(max_gpu_hours))
        except ArithmeticError:
            hours = Decimal(0)
        if not hours.is_finite() or hours <= 0 or hours > 1000 or -hours.as_tuple().exponent > 4:
            raise SpineError("max_gpu_hours is a number above 0 and at most 1000, with at most four decimals")
        if device not in ("auto", "cpu", "cuda"):
            raise SpineError("device must be auto, cpu or cuda")
        if algorithm not in ("auto", "vtrace", "ppo", "mcts"):
            raise SpineError("algorithm must be auto, vtrace, ppo or mcts")
        if optimizer not in ("auto", "adam", "adamw", "muon"):
            raise SpineError("optimizer must be auto, adam, adamw or muon")
        if precision not in ("auto", "fp64", "fp32", "bf16"):
            raise SpineError("precision must be auto, fp64, fp32 or bf16")
        if rollout_precision not in ("auto", "nvfp4"):
            raise SpineError("rollout_precision must be auto or nvfp4")
        if rollout_precision == "nvfp4" and (device == "cpu" or algorithm == "ppo" or precision == "fp64"):
            raise SpineError("nvfp4 rollouts need a GPU (device cuda or auto), not ppo nor fp64")
        payload = {"task_id": task_id, "max_gpu_hours": str(hours)}
        if device != "auto":
            payload["device"] = device
        if algorithm != "auto":
            payload["algorithm"] = algorithm
        if optimizer != "auto":
            payload["optimizer"] = optimizer
        if precision != "auto":
            payload["precision"] = precision
        if rollout_precision != "auto":
            payload["rollout_precision"] = rollout_precision
        return self._request("POST", "/v1/runs", body=payload)

    def run(self, run_id: str) -> Dict[str, Any]:
        """Return one run: its ``status``, ``stage``, ``progress`` (0 to 100), ``message`` and ``result``."""
        return self._get(f"/v1/runs/{_segment(run_id)}")

    def cancel_run(self, run_id: str) -> Dict[str, Any]:
        """Stop a run. A queued run is cancelled at once; a running one stops at its next step."""
        return self._request("POST", f"/v1/runs/{_segment(run_id)}/cancel")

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
            now = (run.get("status"), run.get("stage"), run.get("progress"), run.get("message"))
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
        models = list(self._get("/v1/models").get("models", []))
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
        return self._get(f"/v1/models/{_segment(model_id)}")

    def rename_model(self, model_id: str, name: str) -> Dict[str, Any]:
        """Give a model another name."""
        return self._request("PATCH", f"/v1/models/{_segment(model_id)}", body={"name": name})

    def delete_model(self, model_id: str) -> None:
        """Delete a model permanently. A model that is served is stopped first."""
        self._request("DELETE", f"/v1/models/{_segment(model_id)}")

    def serve_model(
        self, model_id: str, *, precision: Optional[str] = None, nvfp4_activations: bool = False,
    ) -> Dict[str, Any]:
        """Have a model served. It answers once ``serving["status"]`` is ``on``.

        ``precision`` is the numbers it answers in: ``fp32`` (the default), ``bf16`` or
        ``nvfp4`` (4-bit weights from the model's own, on GPUs with FP4 tensor cores; with
        ``nvfp4_activations`` the layers' inputs too). A model already served in another
        precision is stopped first.
        """
        if precision not in (None, "fp32", "bf16", "nvfp4"):
            raise SpineError("precision must be fp32, bf16 or nvfp4")
        if nvfp4_activations and precision != "nvfp4":
            raise SpineError("nvfp4_activations goes with precision nvfp4")
        body = None
        if precision is not None:
            body = {"precision": precision}
            if nvfp4_activations:
                body["nvfp4_activations"] = True
        return self._request("POST", f"/v1/models/{_segment(model_id)}/serve", body=body)

    def stop_model(self, model_id: str) -> Dict[str, Any]:
        """Stop serving a model."""
        return self._request("POST", f"/v1/models/{_segment(model_id)}/stop")

    def decide(
        self,
        model_id: str,
        state: Dict[str, Any],
        *,
        taken: Any = None,
        search_budget_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        """Ask a served model what to do in ``state``. No language model is asked.

        Returns ``action``, ``confidence`` (0 to 1), ``alternatives`` and
        ``policy_top`` (the actions it weighed, each with a ``probability``),
        ``value`` (the outcome it expects), ``decision_id`` (to report the
        outcome against with :meth:`report_outcome`) and ``search_stats``
        (``simulations``, ``depth``, ``time_ms``, ``backend``). With ``taken``,
        what your own system did in this state, the answer also carries
        ``agrees_with_taken``. ``search_budget_ms`` is how long the decision
        may search: 0 asks the network alone, the fastest answer.
        """
        if not isinstance(state, dict):
            raise SpineError("state is a dictionary in the form the model's input_schema gives")
        body: Dict[str, Any] = {"state": state}
        if taken is not None:
            body["taken"] = taken
        if search_budget_ms is not None:
            if (
                isinstance(search_budget_ms, bool)
                or not isinstance(search_budget_ms, int)
                or not 0 <= search_budget_ms <= 10_000
            ):
                raise SpineError("search_budget_ms is a whole number of milliseconds, 0 to 10000")
            body["search_budget_ms"] = search_budget_ms
        return self._request("POST", f"/v1/models/{_segment(model_id)}/decide", body=body)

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
        return self._request(
            "POST",
            "/v1/chat/completions",
            body={"model": model_id, "messages": messages},
            timeout=max(self.timeout, 180.0),
        )

    @property
    def openai_base_url(self) -> str:
        """The address an OpenAI-compatible client takes as its ``base_url``."""
        return self.base_url + "/v1"



PathLike = Union[str, "os.PathLike[str]"]
_TASK_FIELDS = ("name", "goal", "success", "current_method", "constraints", "instructions")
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
