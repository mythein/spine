"""Always-On Projects & Experiences fluent handles, typed status, and client-side zero-leak gate.

Stdlib-only (Python 3.9+), mirroring the Phase A `/v1/projects/*` and `/v1/experiences/*`
contract and backend `mythein/opaque.py` as defense-in-depth.
"""

from __future__ import annotations

import math
import os
import re
import time
import unicodedata
import urllib.error
import urllib.request
from dataclasses import dataclass, field
from decimal import Decimal
from typing import (
    TYPE_CHECKING,
    Any,
    Callable,
    Dict,
    Iterable,
    List,
    Mapping,
    Optional,
    Sequence,
    Tuple,
    Union,
)

from .errors import APIError, SpineError

if TYPE_CHECKING:
    from .client import Client, PathLike

_UNSET: Any = object()

PUBLIC_STAGES = frozenset(
    {
        "idle",
        "setting_up",
        "training",
        "updating",
        "ready",
        "needs_input",
        "paused",
        "archived",
        "error",
    }
)
UPDATE_KINDS = frozenset({"progress", "blocker", "goal_change", "answer", "feedback", "data"})
STORED_UPDATE_KINDS = UPDATE_KINDS | {"onboarding"}
EXPERIENCE_ACTIONS = frozenset({"pause", "resume", "archive", "unarchive", "serve", "stop_serving"})
MAX_INLINE_FILES = 5
MAX_INLINE_FILE_BYTES = 256 * 1024
DEFAULT_CLARIFYING_QUESTION = "What outcome should count as a better result here?"
DEFAULT_ASK_FALLBACK = "The experience gave no answer."
_SLUG_PATTERN = re.compile(r"^[a-z0-9][a-z0-9._-]{0,119}$")
_CODE_NAME_PATTERN = re.compile(
    r"M-v[0-9]{1,3}-[a-z]{3,12}-(?:exp|mod)-(?:mini|midi|maxi)-(?:tr|en)-[0-9a-f]{6}"
)

_OPAQUE_INTERNAL = re.compile(
    r"(?<![a-z0-9])(?:"
    r"devices?|algorithms?|optimizers?|optimisers?|(?:rollout[_ -]?)?precision|"
    r"lanes?\.so|experience\.cpp|review\.json|lane[_ -]?dir|cuda|nvcc|nccl|nvfp4|bf16|fp32|fp64|"
    r"ppo|v[-_ ]?trace|mcts|adamw?|muon|rl_multi_agent|model[-_ ]rollouts|replay[-_ ]batches|"
    r"world[-_ ]model|world_revision|world_policy|reviewed[-_ ]lanes|source_sha256|module_sha256|"
    r"all[-_ ]?reduce|lane[-_ ]module|run\.yaml|experience\.so|spine[-_ ]engine|gpu_vectorized|"
    r"cpu_vectorized|max_policy_lag|snapshot_every|promote_score|demote_score|revisit_every|"
    r"world_mode|multi[-_ ]agent|policy[_ ]network|grader|simulator|harness|rollouts?|"
    r"experience[_ -]?runtime|entity[_ -]?transformer|transformer|gru|mlp|lstm|"
    r"neural[_ -]?net(?:work)?s?|actor[_ -]?critic|on[_ -]?policy[_ -]?ac|"
    r"muzero|lpg(?:[_ -]?disco)?|discorl|disco|"
    r"meta[_ -]?rl|meta[_ -]?trials|rl2|rl²|ada[_ -]?rl|"
    r"sfl|psro|pfsp|physics2d|comm[_ -]?vocab|league[_ -]?kl|self[_ -]?play|"
    r"schema[_ -]?map|safetensors|sprt|spine[_ -]?coord(?:[_ -]?v[0-9]+)?|dlopen|"
    r"bundles?|bundle[_ -]?version|checkpoints?|verifiers?|red[_ -]?team(?:ing)?|"
    r"hyperparameters?|learning[_ -]?rate|hidden[_ -]?size|d[_ -]?model|num[_ -]?heads|"
    r"weights|logits?|gradients?|traceback|(?:[a-z0-9_]+)?exceptions?|stack[_ -]?trace|"
    r"(?:value|type|key|index|attribute|runtime|assertion|memory|system|import|syntax|"
    r"connection|timeout|os|io)error|std::[a-z0-9_]+|"
    r"reinforcement[_ -]?learning|workers?|serving[_ -]?nodes?|"
    r"resolved[_ -]?capabilities|capabilities|"
    r"project[_ -]?memory|task[_ -]?memory|sibling[_ -]?experiences|"
    r"resume[_ -]?snapshot(?:_(?:key|sha256))?|resume[_ -]?layout[_ -]?hash|layout[_ -]?hash|"
    r"replaces[_ -]?model[_ -]?id|engine[_ -]?model|endpoint[_ -]?url|endpoint[_ -]?token|"
    r"mythein[_ -]?agent|training[_ -]?spine[_ -]?engine|"
    r"postgres(?:ql)?|alembic|fastapi|uvicorn|pydantic|sqlalchemy|"
    r"spatial\.so|abi[_ -]?[0-9]+|"
    r"localhost:[0-9]+|(?:[0-9]{1,3}\.){3}[0-9]{1,3}"
    r")(?![a-z0-9])"
    r"|https?://"
    r"|\.(?:py|cpp|hpp|cu|cuh|so|rs|json|yaml|yml|toml|sql|safetensors)(?![a-z0-9])"
    r"|(?:^|\s)~(?:\s|$)",
    re.I,
)
_LOCAL_PATH = re.compile(r"\\|(?:^|[\s:='\"(\x60\[{<>,|*“‘])(?:~|\.\.?)?/[^\s/]|file://", re.I)


def contains_forbidden(value: str) -> bool:
    """True if ``value`` contains local paths, URLs, code extensions, or internal RL/engine terms."""
    normalized = unicodedata.normalize("NFKC", value)
    return bool(_OPAQUE_INTERNAL.search(normalized) or _LOCAL_PATH.search(normalized))


def is_safe_public_text(value: Any, *, limit: int = 300, allow_newlines: bool = False) -> bool:
    """Strict client-side predicate for agent- or system-authored prose."""
    if not isinstance(value, str):
        return False
    if not value.strip() or len(value) > limit:
        return False
    normalized = unicodedata.normalize("NFKC", value)
    if contains_forbidden(normalized):
        return False
    for ch in normalized:
        if ch == "\\":
            return False
        if not allow_newlines and ch in "\r\n\t":
            return False
        if unicodedata.category(ch).startswith("C") and not (allow_newlines and ch == "\n"):
            return False
    return True


def sanitize_text(
    value: Any, *, fallback: str, limit: int = 300, allow_newlines: bool = False
) -> str:
    if isinstance(value, str):
        candidate = value.replace("\r\n", "\n").strip()
        if not allow_newlines:
            candidate = " ".join(candidate.split())
        if is_safe_public_text(candidate, limit=limit, allow_newlines=allow_newlines):
            return candidate
    return fallback


def default_summary_for_stage(stage: str) -> str:
    defaults = {
        "idle": "Created and waiting to start.",
        "setting_up": "Preparing your experience from the brief and files.",
        "updating": "Reviewing your latest updates and adjusting the experience.",
        "training": "Learning in progress.",
        "ready": "Ready.",
        "needs_input": "Mythein needs a quick clarification before continuing.",
        "paused": "Paused. Send resume to continue.",
        "archived": "Archived.",
        "error": "Learning stopped unexpectedly. Send an update or resume to retry.",
    }
    return defaults.get(stage, "Updating experience status.")


def sanitize_schema(raw: Any) -> Optional[Dict[str, Any]]:
    if not isinstance(raw, dict):
        return None
    stack: List[Any] = [raw]
    while stack:
        node = stack.pop()
        if isinstance(node, dict):
            stack.extend(node.keys())
            stack.extend(node.values())
        elif isinstance(node, list):
            stack.extend(node)
        elif isinstance(node, str) and contains_forbidden(node):
            return None
    return raw


def clean_code_name(raw: Any) -> Optional[str]:
    """Return a Mythein code name such as ``M-v13-moonwalk-exp-midi-tr-3fa9c2``.

    Every experience and model has a stable code name. Anything not in that exact shape
    (including a missing value from an older server) is treated as absent.
    """
    if isinstance(raw, str) and _CODE_NAME_PATTERN.fullmatch(raw):
        return raw
    return None


def clean_model_code_name(raw: Any) -> Optional[str]:
    """Return a model's code name (kind ``mod``, such as ``M-v13-moonwalk-mod-midi-tr-8b01de``)."""
    code = clean_code_name(raw)
    return code if code is not None and code.split("-")[3] == "mod" else None


def _sanitize_stage(raw: Any) -> str:
    return raw if isinstance(raw, str) and raw in PUBLIC_STAGES else "idle"


def _sanitize_file(raw: Any) -> Dict[str, Any]:
    if not isinstance(raw, dict):
        return {}
    out: Dict[str, Any] = {}
    fid = raw.get("file_id") or raw.get("id")
    if isinstance(fid, str):
        out["file_id"] = fid
    if isinstance(raw.get("kind"), str):
        out["kind"] = "data" if raw["kind"] == "data" else "context"
    for key in ("name", "content_type", "created_at"):
        if isinstance(raw.get(key), str):
            out[key] = raw[key]
    if raw.get("status") in ("pending", "ready"):
        out["status"] = raw["status"]
    if isinstance(raw.get("size_bytes"), int) and not isinstance(raw.get("size_bytes"), bool):
        out["size_bytes"] = raw["size_bytes"]
    if "uploaded_at" in raw and (raw["uploaded_at"] is None or isinstance(raw["uploaded_at"], str)):
        out["uploaded_at"] = raw["uploaded_at"]
    return out


def _sanitize_project_dict(raw: Any) -> Dict[str, Any]:
    if not isinstance(raw, dict):
        return {}
    out: Dict[str, Any] = {}
    for key in ("project_id", "slug", "name", "summary", "created_at", "updated_at"):
        if isinstance(raw.get(key), str):
            out[key] = raw[key]
    if "context" in raw and (raw["context"] is None or isinstance(raw["context"], str)):
        out["context"] = raw["context"]
    else:
        out["context"] = None
    out["status"] = raw["status"] if raw.get("status") in ("active", "archived") else "active"
    out["experience_count"] = int(raw.get("experience_count") or 0)
    out["live_count"] = int(raw.get("live_count") or 0)
    exps: List[Dict[str, Any]] = []
    if isinstance(raw.get("experiences"), list):
        for item in raw["experiences"]:
            if not isinstance(item, dict):
                continue
            stage = _sanitize_stage(item.get("stage"))
            exps.append(
                {
                    "experience_id": str(item.get("experience_id") or ""),
                    "name": str(item.get("name") or ""),
                    "code_name": clean_code_name(item.get("code_name")),
                    "stage": stage,
                    "summary": sanitize_text(
                        item.get("summary"), fallback=default_summary_for_stage(stage)
                    ),
                    "served": bool(item.get("served", False)),
                    "needs_input": bool(item.get("needs_input", stage == "needs_input")),
                    "updated_at": str(item.get("updated_at") or ""),
                }
            )
    out["experiences"] = exps
    return out


def _sanitize_experience_summary_dict(raw: Any) -> Dict[str, Any]:
    if not isinstance(raw, dict):
        return {}
    stage = _sanitize_stage(raw.get("stage"))
    pct = raw.get("progress_percent")
    progress_percent = (
        max(0, min(100, pct)) if isinstance(pct, int) and not isinstance(pct, bool) else None
    )
    return {
        "experience_id": str(raw.get("experience_id") or ""),
        "project_id": raw.get("project_id") if isinstance(raw.get("project_id"), str) else None,
        "project_slug": raw.get("project_slug") if isinstance(raw.get("project_slug"), str) else None,
        "name": str(raw.get("name") or ""),
        "code_name": clean_code_name(raw.get("code_name")),
        "stage": stage,
        "progress_percent": progress_percent,
        "summary": sanitize_text(raw.get("summary"), fallback=default_summary_for_stage(stage)),
        "served": bool(raw.get("served", False)),
        "needs_input": bool(raw.get("needs_input", stage == "needs_input")),
        "auto_serve": bool(raw.get("auto_serve", True)),
        "pending_updates": max(0, int(raw.get("pending_updates") or 0)),
        "created_at": str(raw.get("created_at") or ""),
        "updated_at": str(raw.get("updated_at") or ""),
    }


def _sanitize_experience_status_dict(raw: Any) -> Dict[str, Any]:
    if not isinstance(raw, dict):
        return {}
    stage = _sanitize_stage(raw.get("stage"))
    pct = raw.get("progress_percent")
    progress_percent = (
        max(0, min(100, pct)) if isinstance(pct, int) and not isinstance(pct, bool) else None
    )
    summary = sanitize_text(raw.get("summary"), fallback=default_summary_for_stage(stage))

    improvement: Optional[Dict[str, str]] = None
    raw_imp = raw.get("improvement")
    if isinstance(raw_imp, dict) and raw_imp.get("verdict") in (
        "improved",
        "no_measurable_gain",
        "inconclusive",
    ):
        verdict = raw_imp["verdict"]
        confidence = (
            raw_imp["confidence"]
            if raw_imp.get("confidence") in ("high", "moderate", "low")
            else "moderate"
        )
        fb_map = {
            "improved": "Outperforms your current approach on held-out scenarios.",
            "no_measurable_gain": "Did not outperform your current approach on held-out scenarios yet.",
            "inconclusive": "Results were inconclusive on held-out scenarios; more context or data may help.",
        }
        improvement = {
            "verdict": verdict,
            "headline": sanitize_text(raw_imp.get("headline"), fallback=fb_map[verdict]),
            "confidence": confidence,
        }

    raw_srv = raw.get("serving") if isinstance(raw.get("serving"), dict) else {}
    srv_status = (
        raw_srv["status"]
        if raw_srv.get("status") in ("off", "starting", "live", "stopping")
        else "off"
    )
    serving = {
        "live": bool(raw_srv.get("live", srv_status == "live")),
        "status": srv_status,
        "supports_sessions": bool(raw_srv.get("supports_sessions", False)),
        "supports_feedback": bool(raw_srv.get("supports_feedback", False)),
        "supports_chat": bool(raw_srv.get("supports_chat", False)),
        "decisions_count": max(0, int(raw_srv.get("decisions_count") or 0)),
        "live_since": raw_srv.get("live_since") if isinstance(raw_srv.get("live_since"), str) else None,
        "model_code_name": clean_model_code_name(raw_srv.get("model_code_name")),
    }

    interface: Optional[Dict[str, Any]] = None
    raw_iface = raw.get("interface")
    if isinstance(raw_iface, dict):
        in_s = sanitize_schema(raw_iface.get("input_schema"))
        out_s = sanitize_schema(raw_iface.get("output_schema"))
        if in_s is not None or out_s is not None:
            interface = {"input_schema": in_s, "output_schema": out_s}

    questions: List[Dict[str, str]] = []
    if stage == "needs_input":
        raw_qs = raw.get("questions") if isinstance(raw.get("questions"), list) else []
        for idx, item in enumerate(raw_qs[:10], start=1):
            qid = f"q{idx}"
            qtext: Any = None
            if isinstance(item, str):
                qtext = item
            elif isinstance(item, dict):
                if isinstance(item.get("id"), str) and re.fullmatch(r"q[1-9][0-9]?", item["id"]):
                    qid = item["id"]
                qtext = item.get("question")
            if isinstance(qtext, str):
                cleaned = " ".join(qtext.replace("\r\n", " ").split())
                if is_safe_public_text(cleaned, limit=500):
                    questions.append({"id": qid, "question": cleaned})
        if not questions:
            questions = [{"id": "q1", "question": DEFAULT_CLARIFYING_QUESTION}]

    raw_budget = raw.get("budget") if isinstance(raw.get("budget"), dict) else {}
    cap_reached = bool(raw_budget.get("cap_reached", False))
    budget = {"cap_reached": cap_reached}

    activity: List[Dict[str, str]] = []
    if isinstance(raw.get("recent_activity"), list):
        for item in raw["recent_activity"][-25:]:
            if not isinstance(item, dict):
                continue
            actor = item.get("actor")
            at = item.get("at")
            kind = item.get("kind")
            text = item.get("text")
            if (
                actor not in ("user", "agent", "system")
                or not isinstance(at, str)
                or not isinstance(kind, str)
                or not isinstance(text, str)
            ):
                continue
            if actor != "user" and not is_safe_public_text(text, limit=240):
                continue
            activity.append({"at": at, "actor": actor, "kind": kind, "text": text})

    raw_sleep = raw.get("idle_sleep_hours")
    idle_sleep = (
        raw_sleep
        if isinstance(raw_sleep, int) and not isinstance(raw_sleep, bool) and 1 <= raw_sleep <= 8760
        else None
    )

    raw_started = raw.get("started_at")
    started_at = (
        raw_started
        if isinstance(raw_started, str) and is_safe_public_text(raw_started, limit=64)
        else None
    )
    training = _sanitize_training_dict(raw.get("training"))

    raw_qpos = raw.get("queue_position")
    queue_position = (
        raw_qpos
        if isinstance(raw_qpos, int) and not isinstance(raw_qpos, bool) and raw_qpos >= 1
        else None
    )

    return {
        "experience_id": str(raw.get("experience_id") or ""),
        "project_id": raw.get("project_id") if isinstance(raw.get("project_id"), str) else None,
        "project_slug": raw.get("project_slug") if isinstance(raw.get("project_slug"), str) else None,
        "name": str(raw.get("name") or ""),
        "code_name": clean_code_name(raw.get("code_name")),
        "stage": stage,
        "progress_percent": progress_percent,
        "queue_position": queue_position,
        "summary": summary,
        "improvement": improvement,
        "serving": serving,
        "interface": interface,
        "questions": questions,
        "budget": budget,
        "pending_updates": max(0, int(raw.get("pending_updates") or 0)),
        "auto_serve": bool(raw.get("auto_serve", True)),
        "auto_resume_on_update": bool(raw.get("auto_resume_on_update", True)),
        "idle_sleep_hours": idle_sleep,
        "recent_activity": activity,
        "files_count": max(0, int(raw.get("files_count") or 0)),
        "created_at": str(raw.get("created_at") or ""),
        "updated_at": str(raw.get("updated_at") or ""),
        "started_at": started_at,
        "training": training,
    }


_TRAINING_INTERNAL_TOKEN = re.compile(r"(?<![a-z0-9])(?:lr|grpo)(?![a-z0-9])", re.I)


def _clean_training_text(raw: Any, limit: int = 300) -> Optional[str]:
    if not isinstance(raw, str):
        return None
    candidate = " ".join(raw.replace("\r\n", "\n").split())
    if is_safe_public_text(candidate, limit=limit) and not _TRAINING_INTERNAL_TOKEN.search(
        unicodedata.normalize("NFKC", candidate)
    ):
        return candidate
    return None


def _clean_training_name(raw: Any) -> Optional[str]:
    if not isinstance(raw, str):
        return None
    candidate = raw.strip()
    if not candidate or len(candidate) > 100 or "/" in candidate or "\\" in candidate:
        return None
    return _clean_training_text(candidate, limit=100)


def _nonneg_int(val: Any) -> Optional[int]:
    return val if isinstance(val, int) and not isinstance(val, bool) and val >= 0 else None


def _finite_float(val: Any, *, nonneg: bool = False) -> Optional[float]:
    if type(val) not in (int, float):
        return None
    fval = float(val)
    if not math.isfinite(fval) or (nonneg and fval < 0.0):
        return None
    return fval


def _sanitize_training_dict(raw: Any) -> Optional[Dict[str, Any]]:
    if not isinstance(raw, dict):
        return None
    clean: Dict[str, Any] = {}
    for key in ("round", "total_rounds", "step", "total_steps", "actors", "rollouts", "simulations"):
        n = _nonneg_int(raw.get(key))
        if n is not None:
            clean[key] = n
    for key in ("elapsed_seconds", "eta_seconds", "episodes_per_sec"):
        fval = _finite_float(raw.get(key), nonneg=True)
        if fval is not None:
            clean[key] = fval

    raw_best = raw.get("best")
    if isinstance(raw_best, dict):
        best: Dict[str, Any] = {}
        for key in ("round", "step"):
            n = _nonneg_int(raw_best.get(key))
            if n is not None:
                best[key] = n
        for key in ("score", "difference"):
            fval = _finite_float(raw_best.get(key))
            if fval is not None:
                best[key] = fval
        if best:
            clean["best"] = best

    raw_points = raw.get("points")
    if isinstance(raw_points, list):
        points: List[Dict[str, Any]] = []
        for item in raw_points[-2000:]:
            if not isinstance(item, dict):
                continue
            pt: Dict[str, Any] = {}
            for key in ("step", "round", "episodes"):
                n = _nonneg_int(item.get(key))
                if n is not None:
                    pt[key] = n
            for key in ("elapsed_seconds", "margin", "episodes_per_sec"):
                fval = _finite_float(item.get(key), nonneg=True)
                if fval is not None:
                    pt[key] = fval
            for key in ("policy_score", "selection_score", "baseline_score", "difference"):
                fval = _finite_float(item.get(key))
                if fval is not None:
                    pt[key] = fval
            if pt:
                points.append(pt)
        if points:
            clean["points"] = points

    raw_ckpts = raw.get("checkpoints")
    if isinstance(raw_ckpts, list):
        ckpts: List[Dict[str, Any]] = []
        for item in raw_ckpts[-200:]:
            if not isinstance(item, dict):
                continue
            ckpt: Dict[str, Any] = {}
            name = _clean_training_name(item.get("name"))
            if name is not None:
                ckpt["name"] = name
            for key in ("round", "step"):
                n = _nonneg_int(item.get(key))
                if n is not None:
                    ckpt[key] = n
            for key in ("score", "difference"):
                fval = _finite_float(item.get(key))
                if fval is not None:
                    ckpt[key] = fval
            if isinstance(item.get("best"), bool):
                ckpt["best"] = item["best"]
            at = item.get("at")
            if isinstance(at, str) and is_safe_public_text(at, limit=64):
                ckpt["at"] = at
            if ckpt:
                ckpts.append(ckpt)
        if ckpts:
            clean["checkpoints"] = ckpts

    raw_events = raw.get("events")
    if isinstance(raw_events, list):
        events: List[Dict[str, Any]] = []
        for item in raw_events[-200:]:
            if not isinstance(item, dict):
                continue
            msg = _clean_training_text(item.get("message"), limit=300)
            if msg is None:
                continue
            ev: Dict[str, Any] = {}
            at = item.get("at")
            if isinstance(at, str) and is_safe_public_text(at, limit=64):
                ev["at"] = at
            elapsed = _finite_float(item.get("elapsed_seconds"), nonneg=True)
            if elapsed is not None:
                ev["elapsed_seconds"] = elapsed
            kind = item.get("kind")
            if isinstance(kind, str) and re.fullmatch(r"[A-Za-z0-9_-]{1,40}", kind):
                ev["kind"] = kind
            ev["message"] = msg
            events.append(ev)
        if events:
            clean["events"] = events

    raw_learned = raw.get("learned")
    if isinstance(raw_learned, list):
        learned = [
            text
            for item in raw_learned[:50]
            if (text := _clean_training_text(item, limit=300)) is not None
        ]
        if learned:
            clean["learned"] = learned

    return clean or None


def _sanitize_update_response_dict(raw: Any) -> Dict[str, Any]:
    if not isinstance(raw, dict):
        return {}
    stage = _sanitize_stage(raw.get("stage"))
    return {
        "experience_id": str(raw.get("experience_id") or ""),
        "update_id": str(raw.get("update_id") or ""),
        "update_seq": int(raw.get("update_seq") or 0),
        "kind": raw["kind"] if raw.get("kind") in UPDATE_KINDS else "progress",
        "stage": stage,
        "summary": sanitize_text(raw.get("summary"), fallback=default_summary_for_stage(stage)),
        "resume_action": str(raw.get("resume_action") or "recorded_only"),
        "files_uploaded": [
            _sanitize_file(item) for item in (raw.get("files_uploaded") or []) if isinstance(item, dict)
        ],
        "created_at": str(raw.get("created_at") or ""),
    }


def _sanitize_update_item(raw: Any) -> Dict[str, Any]:
    if not isinstance(raw, dict):
        return {}
    return {
        "update_id": str(raw.get("update_id") or ""),
        "seq": int(raw.get("seq") or 0),
        "kind": raw["kind"] if raw.get("kind") in STORED_UPDATE_KINDS else "progress",
        "message": str(raw.get("message") or ""),
        "file_ids": [str(f) for f in (raw.get("file_ids") or []) if isinstance(f, str)],
        "created_at": str(raw.get("created_at") or ""),
    }


def _sanitize_experience_decision(raw: Any) -> Dict[str, Any]:
    if not isinstance(raw, dict):
        return {}
    clean: Dict[str, Any] = {}
    for key in ("experience_id", "decision_id"):
        if key in raw:
            val = raw[key]
            if val is None or (isinstance(val, str) and not contains_forbidden(val)):
                clean[key] = val
    if "action" in raw:
        clean["action"] = raw["action"]
    for key in ("confidence", "value", "latency_ms"):
        if key in raw:
            val = raw[key]
            if val is None or (type(val) in (int, float) and math.isfinite(float(val))):
                clean[key] = val
    if "agrees_with_taken" in raw and (raw["agrees_with_taken"] is None or isinstance(raw["agrees_with_taken"], bool)):
        clean["agrees_with_taken"] = raw["agrees_with_taken"]
    if isinstance(raw.get("alternatives"), list):
        alts: List[Dict[str, Any]] = []
        for entry in raw["alternatives"]:
            if not isinstance(entry, dict) or "action" not in entry:
                continue
            item: Dict[str, Any] = {"action": entry["action"]}
            for pk in ("probability", "prob"):
                if pk in entry and (
                    entry[pk] is None
                    or (type(entry[pk]) in (int, float) and math.isfinite(float(entry[pk])))
                ):
                    item[pk] = entry[pk]
            alts.append(item)
        clean["alternatives"] = alts
    return clean


def _sanitize_ask_experience(raw: Any) -> Dict[str, Any]:
    if not isinstance(raw, dict):
        return {"answer": DEFAULT_ASK_FALLBACK}
    out: Dict[str, Any] = {}
    if isinstance(raw.get("experience_id"), str):
        out["experience_id"] = raw["experience_id"]
    out["answer"] = sanitize_text(
        raw.get("answer"),
        fallback=DEFAULT_ASK_FALLBACK,
        limit=16_000,
        allow_newlines=True,
    )
    if "decision" in raw:
        out["decision"] = (
            _sanitize_experience_decision(raw["decision"])
            if isinstance(raw["decision"], dict)
            else None
        )
    return out


# --- Typed Dataclasses -------------------------------------------------------------------


@dataclass(frozen=True)
class Improvement:
    verdict: str
    headline: str
    confidence: str

    def to_dict(self) -> Dict[str, str]:
        return {
            "verdict": self.verdict,
            "headline": self.headline,
            "confidence": self.confidence,
        }


@dataclass(frozen=True)
class ExperienceServing:
    live: bool
    status: str
    supports_sessions: bool = False
    supports_feedback: bool = False
    supports_chat: bool = False
    decisions_count: int = 0
    live_since: Optional[str] = None
    model_code_name: Optional[str] = None
    """Code name of the model that answers (or the best model while none is live); None otherwise."""

    def to_dict(self) -> Dict[str, Any]:
        return {
            "live": self.live,
            "status": self.status,
            "supports_sessions": self.supports_sessions,
            "supports_feedback": self.supports_feedback,
            "supports_chat": self.supports_chat,
            "decisions_count": self.decisions_count,
            "live_since": self.live_since,
            "model_code_name": self.model_code_name,
        }


@dataclass(frozen=True)
class ExperienceInterface:
    input_schema: Optional[Dict[str, Any]] = None
    output_schema: Optional[Dict[str, Any]] = None

    def to_dict(self) -> Dict[str, Any]:
        return {
            "input_schema": self.input_schema,
            "output_schema": self.output_schema,
        }


@dataclass(frozen=True)
class ClarifyingQuestion:
    id: str
    question: str

    def to_dict(self) -> Dict[str, str]:
        return {"id": self.id, "question": self.question}


@dataclass(frozen=True)
class ExperienceBudget:
    cap_reached: bool = False

    def to_dict(self) -> Dict[str, Any]:
        return {"cap_reached": self.cap_reached}


@dataclass(frozen=True)
class ActivityItem:
    at: str
    actor: str
    kind: str
    text: str

    def to_dict(self) -> Dict[str, str]:
        return {"at": self.at, "actor": self.actor, "kind": self.kind, "text": self.text}


@dataclass(frozen=True)
class ExperienceSummary:
    experience_id: str
    project_id: Optional[str]
    project_slug: Optional[str]
    name: str
    stage: str
    progress_percent: Optional[int]
    summary: str
    served: bool
    needs_input: bool
    auto_serve: bool
    pending_updates: int
    created_at: str
    updated_at: str
    code_name: Optional[str] = None
    """Stable code name, for example ``M-v13-moonwalk-exp-midi-tr-3fa9c2``; None on older servers."""

    @classmethod
    def from_raw(cls, raw: Mapping[str, Any]) -> "ExperienceSummary":
        data = _sanitize_experience_summary_dict(dict(raw))
        return cls(**data)

    def to_dict(self) -> Dict[str, Any]:
        return {
            "experience_id": self.experience_id,
            "project_id": self.project_id,
            "project_slug": self.project_slug,
            "name": self.name,
            "code_name": self.code_name,
            "stage": self.stage,
            "progress_percent": self.progress_percent,
            "summary": self.summary,
            "served": self.served,
            "needs_input": self.needs_input,
            "auto_serve": self.auto_serve,
            "pending_updates": self.pending_updates,
            "created_at": self.created_at,
            "updated_at": self.updated_at,
        }


@dataclass(frozen=True)
class ExperienceStatus:
    experience_id: str
    project_id: Optional[str]
    project_slug: Optional[str]
    name: str
    stage: str
    progress_percent: Optional[int]
    summary: str
    improvement: Optional[Improvement]
    serving: ExperienceServing
    interface: Optional[ExperienceInterface]
    questions: Tuple[ClarifyingQuestion, ...]
    budget: ExperienceBudget
    pending_updates: int
    auto_serve: bool
    auto_resume_on_update: bool
    idle_sleep_hours: Optional[int]
    recent_activity: Tuple[ActivityItem, ...]
    files_count: int
    created_at: str
    updated_at: str
    started_at: Optional[str] = None
    training: Optional[Dict[str, Any]] = None
    queue_position: Optional[int] = None
    code_name: Optional[str] = None
    """Stable code name, for example ``M-v13-moonwalk-exp-midi-tr-3fa9c2``; None on older servers."""

    @property
    def model_code_name(self) -> Optional[str]:
        """Code name of the experience's model (``serving.model_code_name``), or None."""
        return self.serving.model_code_name

    @classmethod
    def from_raw(cls, raw: Mapping[str, Any]) -> "ExperienceStatus":
        d = _sanitize_experience_status_dict(dict(raw))
        return cls(
            experience_id=d["experience_id"],
            project_id=d["project_id"],
            project_slug=d["project_slug"],
            name=d["name"],
            stage=d["stage"],
            progress_percent=d["progress_percent"],
            summary=d["summary"],
            improvement=Improvement(**d["improvement"]) if d["improvement"] is not None else None,
            serving=ExperienceServing(**d["serving"]),
            interface=ExperienceInterface(**d["interface"]) if d["interface"] is not None else None,
            questions=tuple(ClarifyingQuestion(**q) for q in d["questions"]),
            budget=ExperienceBudget(**d["budget"]),
            pending_updates=d["pending_updates"],
            auto_serve=d["auto_serve"],
            auto_resume_on_update=d["auto_resume_on_update"],
            idle_sleep_hours=d["idle_sleep_hours"],
            recent_activity=tuple(ActivityItem(**a) for a in d["recent_activity"]),
            files_count=d["files_count"],
            created_at=d["created_at"],
            updated_at=d["updated_at"],
            started_at=d["started_at"],
            training=d["training"],
            queue_position=d["queue_position"],
            code_name=d["code_name"],
        )

    def to_dict(self) -> Dict[str, Any]:
        out = {
            "experience_id": self.experience_id,
            "project_id": self.project_id,
            "project_slug": self.project_slug,
            "name": self.name,
            "code_name": self.code_name,
            "stage": self.stage,
            "progress_percent": self.progress_percent,
            "summary": self.summary,
            "improvement": self.improvement.to_dict() if self.improvement else None,
            "serving": self.serving.to_dict(),
            "interface": self.interface.to_dict() if self.interface else None,
            "questions": [q.to_dict() for q in self.questions],
            "budget": self.budget.to_dict(),
            "pending_updates": self.pending_updates,
            "auto_serve": self.auto_serve,
            "auto_resume_on_update": self.auto_resume_on_update,
            "idle_sleep_hours": self.idle_sleep_hours,
            "recent_activity": [a.to_dict() for a in self.recent_activity],
            "files_count": self.files_count,
            "created_at": self.created_at,
            "updated_at": self.updated_at,
            "started_at": self.started_at,
            "training": self.training,
        }
        if self.queue_position is not None:
            out["queue_position"] = self.queue_position
        return out


@dataclass(frozen=True)
class ExperienceUpdateResult:
    experience_id: str
    update_id: str
    update_seq: int
    kind: str
    stage: str
    summary: str
    resume_action: str
    files_uploaded: Tuple[Dict[str, Any], ...] = field(default_factory=tuple)
    created_at: str = ""

    @classmethod
    def from_raw(cls, raw: Mapping[str, Any]) -> "ExperienceUpdateResult":
        d = _sanitize_update_response_dict(dict(raw))
        return cls(
            experience_id=d["experience_id"],
            update_id=d["update_id"],
            update_seq=d["update_seq"],
            kind=d["kind"],
            stage=d["stage"],
            summary=d["summary"],
            resume_action=d["resume_action"],
            files_uploaded=tuple(d["files_uploaded"]),
            created_at=d["created_at"],
        )

    def to_dict(self) -> Dict[str, Any]:
        return {
            "experience_id": self.experience_id,
            "update_id": self.update_id,
            "update_seq": self.update_seq,
            "kind": self.kind,
            "stage": self.stage,
            "summary": self.summary,
            "resume_action": self.resume_action,
            "files_uploaded": list(self.files_uploaded),
            "created_at": self.created_at,
        }


# --- Fluent Resource Handles & Namespaces ------------------------------------------------


def _validate_non_blank(value: Any, name: str, limit: int, *, single_line: bool = False) -> str:
    if not isinstance(value, str):
        raise SpineError(f"{name} must be a string")
    cleaned = value.replace("\r\n", "\n").strip()
    if not cleaned or len(cleaned) > limit:
        raise SpineError(f"{name} must be 1 to {limit} non-blank characters")
    if single_line and ("\n" in cleaned or "\t" in cleaned):
        raise SpineError(f"{name} must be a single line")
    if any(unicodedata.category(ch) == "Cc" and (single_line or ch not in "\n\t") for ch in cleaned):
        raise SpineError(f"{name} must not contain control characters")
    return cleaned


def _validate_slug(value: Any) -> str:
    if not isinstance(value, str):
        raise SpineError("slug must be a string")
    cleaned = value.strip().lower()
    if not _SLUG_PATTERN.fullmatch(cleaned):
        raise SpineError(
            "slug must start with a lowercase letter or digit and use only lowercase letters, "
            "digits, '.', '_', or '-' (max 120 chars)"
        )
    return cleaned


def _validate_hours(value: Any, name: str, max_hours: float) -> str:
    if isinstance(value, bool):
        raise SpineError(f"{name} must be a positive number")
    try:
        dec = Decimal(str(value))
    except ArithmeticError:
        dec = Decimal(0)
    exp = dec.as_tuple().exponent
    if not dec.is_finite() or dec <= 0 or dec > Decimal(str(max_hours)) or not isinstance(exp, int) or -exp > 4:
        raise SpineError(f"{name} must be > 0 and <= {max_hours}, with at most four decimals")
    return str(dec)


def _normalize_file_specs(
    files: Iterable[Any],
    context_files: Iterable[PathLike],
) -> List[Tuple[str, str, Optional[str]]]:
    specs: List[Tuple[str, str, Optional[str]]] = []
    for entry in files:
        if isinstance(entry, Mapping):
            raw_path = entry.get("path")
            if not raw_path:
                raise SpineError("each file mapping must include 'path'")
            kind = str(entry.get("kind") or "data")
            if kind not in ("data", "context"):
                raise SpineError("file kind must be 'data' or 'context'")
            name = entry.get("name")
            if name is not None and not isinstance(name, str):
                raise SpineError("file name must be a string")
            specs.append((os.fspath(raw_path), kind, name))
        elif isinstance(entry, tuple) and len(entry) == 2:
            raw_path, kind = entry
            if kind not in ("data", "context"):
                raise SpineError("file kind must be 'data' or 'context'")
            specs.append((os.fspath(raw_path), kind, None))
        else:
            specs.append((os.fspath(entry), "data", None))
    for path in context_files:
        specs.append((os.fspath(path), "context", None))
    return specs


def _validate_inline_files(inline_files: Optional[Sequence[Mapping[str, Any]]]) -> Optional[List[Dict[str, Any]]]:
    if inline_files is None:
        return None
    if len(inline_files) > MAX_INLINE_FILES:
        raise SpineError(f"at most {MAX_INLINE_FILES} inline files are allowed per call")
    out: List[Dict[str, Any]] = []
    for item in inline_files:
        if not isinstance(item, Mapping):
            raise SpineError("each inline file must be a mapping")
        name = item.get("name")
        if not isinstance(name, str) or not name.strip() or name.startswith(".") or "/" in name or "\\" in name:
            raise SpineError("inline file name must be a plain filename without folders or leading dot")
        kind = str(item.get("kind") or "context")
        if kind not in ("data", "context"):
            raise SpineError("inline file kind must be 'data' or 'context'")
        content = item.get("content")
        if not isinstance(content, str):
            raise SpineError("inline file content must be a string")
        raw_bytes = content.encode("utf-8")
        if not raw_bytes or len(raw_bytes) > MAX_INLINE_FILE_BYTES:
            raise SpineError(f"inline file content must be 1 to {MAX_INLINE_FILE_BYTES} bytes")
        entry: Dict[str, Any] = {"name": name.strip(), "kind": kind, "content": content}
        if isinstance(item.get("content_type"), str):
            entry["content_type"] = item["content_type"]
        out.append(entry)
    return out or None


class Project:
    """Fluent handle for a persistent Mythein Project."""

    def __init__(self, client: "Client", raw: Mapping[str, Any]) -> None:
        self._client = client
        self._apply(_sanitize_project_dict(dict(raw)))

    def _apply(self, data: Dict[str, Any]) -> None:
        self.project_id: str = data["project_id"]
        self.slug: str = data["slug"]
        self.name: str = data["name"]
        self.summary: str = data["summary"]
        self.context: Optional[str] = data.get("context")
        self.status: str = data["status"]
        self.experience_count: int = data["experience_count"]
        self.live_count: int = data["live_count"]
        self.created_at: str = data["created_at"]
        self.updated_at: str = data["updated_at"]
        self.experiences: Tuple[Dict[str, Any], ...] = tuple(data.get("experiences") or ())

    def __repr__(self) -> str:
        return f"Project(slug={self.slug!r}, project_id={self.project_id!r}, status={self.status!r})"

    def to_dict(self) -> Dict[str, Any]:
        return {
            "project_id": self.project_id,
            "slug": self.slug,
            "name": self.name,
            "summary": self.summary,
            "context": self.context,
            "status": self.status,
            "experience_count": self.experience_count,
            "live_count": self.live_count,
            "created_at": self.created_at,
            "updated_at": self.updated_at,
            "experiences": list(self.experiences),
        }

    def refresh(self, *, include_archived: bool = False) -> "Project":
        updated = self._client.projects.get(self.project_id, include_archived=include_archived)
        self._apply(updated.to_dict())
        return self

    def update(
        self,
        *,
        name: Optional[str] = None,
        summary: Optional[str] = None,
        context: Any = _UNSET,
        status: Optional[str] = None,
    ) -> "Project":
        updated = self._client.projects.update(
            self.project_id,
            name=name,
            summary=summary,
            context=context,
            status=status,
        )
        self._apply(updated.to_dict())
        return self

    def list_experiences(self, *, include_archived: bool = False) -> List[ExperienceSummary]:
        return self._client.experiences.list(
            project_id=self.project_id, include_archived=include_archived
        )

    def create_experience(
        self,
        brief: Optional[str] = None,
        *,
        name: Optional[str] = None,
        success_criteria: Optional[str] = None,
        current_method: Optional[str] = None,
        constraints: Optional[str] = None,
        files: Iterable[Any] = (),
        context_files: Iterable[PathLike] = (),
        inline_files: Optional[Sequence[Mapping[str, Any]]] = None,
        auto_serve: bool = True,
        auto_resume_on_update: bool = True,
        default_run_gpu_hours: Optional[Union[int, float, Decimal, str]] = None,
        budget_cap_gpu_hours: Any = _UNSET,
        idle_sleep_hours: Any = _UNSET,
        start: bool = True,
    ) -> "Experience":
        if brief is None:
            raise SpineError("brief is required when creating an experience")
        return self._client.experiences.create(
            self.project_id,
            brief,
            name=name,
            success_criteria=success_criteria,
            current_method=current_method,
            constraints=constraints,
            files=files,
            context_files=context_files,
            inline_files=inline_files,
            auto_serve=auto_serve,
            auto_resume_on_update=auto_resume_on_update,
            default_run_gpu_hours=default_run_gpu_hours,
            budget_cap_gpu_hours=budget_cap_gpu_hours,
            idle_sleep_hours=idle_sleep_hours,
            start=start,
        )


class Experience:
    """Fluent handle for a persistent Always-On Experience."""

    def __init__(self, client: "Client", status: ExperienceStatus) -> None:
        self._client = client
        self._apply_status(status)

    def _apply_status(self, status: ExperienceStatus) -> None:
        self.experience_id: str = status.experience_id
        self.project_id: Optional[str] = status.project_id
        self.project_slug: Optional[str] = status.project_slug
        self.name: str = status.name
        self.code_name: Optional[str] = status.code_name
        self.stage: str = status.stage
        self.summary: str = status.summary
        self.last_status: ExperienceStatus = status

    def __repr__(self) -> str:
        return (
            f"Experience(experience_id={self.experience_id!r}, name={self.name!r}, "
            f"stage={self.stage!r})"
        )

    def to_dict(self) -> Dict[str, Any]:
        return self.last_status.to_dict()

    def status(self) -> ExperienceStatus:
        st = self._client.experiences.status(self.experience_id)
        self._apply_status(st)
        return st

    def update(
        self,
        message: str,
        *,
        kind: str = "progress",
        files: Iterable[Any] = (),
        context_files: Iterable[PathLike] = (),
        inline_files: Optional[Sequence[Mapping[str, Any]]] = None,
        resume: bool = True,
    ) -> ExperienceUpdateResult:
        res = self._client.experiences.update(
            self.experience_id,
            message,
            kind=kind,
            files=files,
            context_files=context_files,
            inline_files=inline_files,
            resume=resume,
        )
        self.stage = res.stage
        self.summary = res.summary
        return res

    def updates(self, *, limit: int = 50) -> List[Dict[str, Any]]:
        return self._client.experiences.updates(self.experience_id, limit=limit)

    def files(self) -> List[Dict[str, Any]]:
        return self._client.experiences.files(self.experience_id)

    def upload_file(
        self, path: PathLike, *, kind: str = "data", name: Optional[str] = None
    ) -> Dict[str, Any]:
        return self._client.experiences.upload_file(self.experience_id, path, kind=kind, name=name)

    def delete_file(self, file_id: str) -> None:
        self._client.experiences.delete_file(self.experience_id, file_id)

    def set_state(
        self,
        *,
        action: Optional[str] = None,
        auto_serve: Optional[bool] = None,
        auto_resume_on_update: Optional[bool] = None,
        budget_cap_gpu_hours: Any = _UNSET,
        default_run_gpu_hours: Optional[Union[int, float, Decimal, str]] = None,
        idle_sleep_hours: Any = _UNSET,
    ) -> ExperienceStatus:
        st = self._client.experiences.set_state(
            self.experience_id,
            action=action,
            auto_serve=auto_serve,
            auto_resume_on_update=auto_resume_on_update,
            budget_cap_gpu_hours=budget_cap_gpu_hours,
            default_run_gpu_hours=default_run_gpu_hours,
            idle_sleep_hours=idle_sleep_hours,
        )
        self._apply_status(st)
        return st

    def pause(self) -> ExperienceStatus:
        return self.set_state(action="pause")

    def resume(self, *, budget_cap_gpu_hours: Any = _UNSET) -> ExperienceStatus:
        return self.set_state(action="resume", budget_cap_gpu_hours=budget_cap_gpu_hours)

    def archive(self) -> ExperienceStatus:
        return self.set_state(action="archive")

    def unarchive(self) -> ExperienceStatus:
        return self.set_state(action="unarchive")

    def serve(self) -> ExperienceStatus:
        return self.set_state(action="serve")

    def stop_serving(self) -> ExperienceStatus:
        return self.set_state(action="stop_serving")

    def wait_ready(
        self,
        *,
        interval: float = 3.0,
        timeout: Optional[float] = None,
        on_status: Optional[Callable[[ExperienceStatus], None]] = None,
        wait_for_live: bool = True,
    ) -> ExperienceStatus:
        st = self._client.experiences.wait_ready(
            self.experience_id,
            interval=interval,
            timeout=timeout,
            on_status=on_status,
            wait_for_live=wait_for_live,
        )
        self._apply_status(st)
        return st

    def decide(
        self,
        state: Dict[str, Any],
        *,
        taken: Any = None,
        effort: Optional[str] = None,
        session_id: Optional[str] = None,
        reset_session: Optional[bool] = None,
        feedback: Optional[Mapping[str, Any]] = None,
    ) -> Dict[str, Any]:
        return self._client.experiences.decide(
            self.experience_id,
            state,
            taken=taken,
            effort=effort,
            session_id=session_id,
            reset_session=reset_session,
            feedback=feedback,
        )

    def ask(self, question: str) -> Dict[str, Any]:
        return self._client.experiences.ask(self.experience_id, question)


class ProjectsClient:
    """Resource handle for ``client.projects``."""

    def __init__(self, client: "Client") -> None:
        self._client = client

    def list(self, *, include_archived: bool = False) -> List[Project]:
        query = {"include_archived": "true"} if include_archived else None
        raw = self._client._get("/v1/projects", query)
        return [Project(self._client, row) for row in (raw.get("projects") or []) if isinstance(row, dict)]

    def create(
        self,
        name: str,
        summary: str,
        *,
        context: Optional[str] = None,
        slug: Optional[str] = None,
    ) -> Project:
        body: Dict[str, Any] = {
            "name": _validate_non_blank(name, "name", 100, single_line=True),
            "summary": _validate_non_blank(summary, "summary", 2000),
        }
        if context is not None:
            body["context"] = _validate_non_blank(context, "context", 20_000)
        if slug is not None:
            body["slug"] = _validate_slug(slug)
        raw = self._client._request("POST", "/v1/projects", body=body)
        return Project(self._client, raw)

    def get(self, project_id: str, *, include_archived: bool = False) -> Project:
        from .client import _segment

        query = {"include_archived": "true"} if include_archived else None
        raw = self._client._get(f"/v1/projects/{_segment(project_id)}", query)
        return Project(self._client, raw)

    def update(
        self,
        project_id: str,
        *,
        name: Optional[str] = None,
        summary: Optional[str] = None,
        context: Any = _UNSET,
        status: Optional[str] = None,
    ) -> Project:
        from .client import _segment

        body: Dict[str, Any] = {}
        if name is not None:
            body["name"] = _validate_non_blank(name, "name", 100, single_line=True)
        if summary is not None:
            body["summary"] = _validate_non_blank(summary, "summary", 2000)
        if context is not _UNSET:
            body["context"] = None if context is None else _validate_non_blank(context, "context", 20_000)
        if status is not None:
            if status not in ("active", "archived"):
                raise SpineError("status must be 'active' or 'archived'")
            body["status"] = status
        if not body:
            raise SpineError("provide at least one field to update")
        raw = self._client._request("PATCH", f"/v1/projects/{_segment(project_id)}", body=body)
        return Project(self._client, raw)


class ExperiencesClient:
    """Resource handle for ``client.experiences``."""

    def __init__(self, client: "Client") -> None:
        self._client = client

    def list(
        self, *, project_id: Optional[str] = None, include_archived: bool = False
    ) -> List[ExperienceSummary]:
        query: Dict[str, str] = {}
        if project_id is not None:
            query["project_id"] = project_id.strip()
        if include_archived:
            query["include_archived"] = "true"
        raw = self._client._get("/v1/experiences", query or None)
        return [
            ExperienceSummary.from_raw(row)
            for row in (raw.get("experiences") or [])
            if isinstance(row, dict)
        ]

    def create(
        self,
        project_id: str,
        brief: str,
        *,
        name: Optional[str] = None,
        success_criteria: Optional[str] = None,
        current_method: Optional[str] = None,
        constraints: Optional[str] = None,
        files: Iterable[Any] = (),
        context_files: Iterable[PathLike] = (),
        inline_files: Optional[Sequence[Mapping[str, Any]]] = None,
        auto_serve: bool = True,
        auto_resume_on_update: bool = True,
        default_run_gpu_hours: Optional[Union[int, float, Decimal, str]] = None,
        budget_cap_gpu_hours: Any = _UNSET,
        idle_sleep_hours: Any = _UNSET,
        start: bool = True,
    ) -> Experience:
        from .client import _local_file

        if not isinstance(project_id, str) or not project_id.strip():
            raise SpineError("project_id is required")
        cleaned_brief = _validate_non_blank(brief, "brief", 4000)
        staged = _normalize_file_specs(files, context_files)
        for path, _, _ in staged:
            _local_file(path)
        cleaned_inline = _validate_inline_files(inline_files)

        defer_start = bool(start and staged)
        body: Dict[str, Any] = {
            "project_id": project_id.strip(),
            "brief": cleaned_brief,
            "auto_serve": bool(auto_serve),
            "auto_resume_on_update": bool(auto_resume_on_update),
            "start": bool(start and not defer_start),
        }
        if name is not None:
            body["name"] = _validate_non_blank(name, "name", 100, single_line=True)
        if success_criteria is not None:
            body["success_criteria"] = _validate_non_blank(success_criteria, "success_criteria", 4000)
        if current_method is not None:
            body["current_method"] = _validate_non_blank(current_method, "current_method", 4000)
        if constraints is not None:
            body["constraints"] = _validate_non_blank(constraints, "constraints", 4000)
        if default_run_gpu_hours is not None:
            body["default_run_gpu_hours"] = _validate_hours(
                default_run_gpu_hours, "default_run_gpu_hours", 1000.0
            )
        if budget_cap_gpu_hours is not _UNSET:
            body["budget_cap_gpu_hours"] = (
                None
                if budget_cap_gpu_hours is None
                else _validate_hours(budget_cap_gpu_hours, "budget_cap_gpu_hours", 100_000.0)
            )
        if idle_sleep_hours is not _UNSET:
            if idle_sleep_hours is not None and (
                isinstance(idle_sleep_hours, bool)
                or not isinstance(idle_sleep_hours, int)
                or not (1 <= idle_sleep_hours <= 8760)
            ):
                raise SpineError("idle_sleep_hours must be an integer between 1 and 8760, or None")
            body["idle_sleep_hours"] = idle_sleep_hours
        if cleaned_inline is not None:
            body["inline_files"] = cleaned_inline

        created_status = ExperienceStatus.from_raw(
            self._client._request("POST", "/v1/experiences", body=body)
        )
        exp_id = created_status.experience_id

        if staged:
            for path, kind, override_name in staged:
                self.upload_file(exp_id, path, kind=kind, name=override_name)
            if defer_start:
                created_status = self.set_state(exp_id, action="resume")
            else:
                created_status = self.status(exp_id)
        return Experience(self._client, created_status)

    def get(self, experience_id: str) -> Experience:
        return Experience(self._client, self.status(experience_id))

    def status(self, experience_id: str) -> ExperienceStatus:
        from .client import _segment

        raw = self._client._get(f"/v1/experiences/{_segment(experience_id)}/status")
        return ExperienceStatus.from_raw(raw)

    def update(
        self,
        experience_id: str,
        message: str,
        *,
        kind: str = "progress",
        files: Iterable[Any] = (),
        context_files: Iterable[PathLike] = (),
        inline_files: Optional[Sequence[Mapping[str, Any]]] = None,
        resume: bool = True,
    ) -> ExperienceUpdateResult:
        from .client import _local_file, _segment

        cleaned_message = _validate_non_blank(message, "message", 8000)
        if kind not in UPDATE_KINDS:
            raise SpineError(f"kind must be one of {', '.join(sorted(UPDATE_KINDS))}")
        staged = _normalize_file_specs(files, context_files)
        if len(staged) > 50:
            raise SpineError("at most 50 files can be attached to one update")
        for path, _, _ in staged:
            _local_file(path)
        cleaned_inline = _validate_inline_files(inline_files)

        uploaded: List[Dict[str, Any]] = []
        file_ids: List[str] = []
        for path, fkind, override_name in staged:
            rec = self.upload_file(experience_id, path, kind=fkind, name=override_name)
            uploaded.append(rec)
            if rec.get("file_id"):
                file_ids.append(rec["file_id"])

        body: Dict[str, Any] = {
            "message": cleaned_message,
            "kind": kind,
            "resume": bool(resume),
        }
        if file_ids:
            body["file_ids"] = file_ids
        if cleaned_inline is not None:
            body["inline_files"] = cleaned_inline

        raw = self._client._request(
            "POST", f"/v1/experiences/{_segment(experience_id)}/updates", body=body
        )
        parsed = _sanitize_update_response_dict(raw)
        if uploaded:
            parsed["files_uploaded"] = uploaded + list(parsed.get("files_uploaded") or [])
        return ExperienceUpdateResult.from_raw(parsed)

    def updates(self, experience_id: str, *, limit: int = 50) -> List[Dict[str, Any]]:
        from .client import _segment

        if isinstance(limit, bool) or not isinstance(limit, int) or not (1 <= limit <= 200):
            raise SpineError("limit must be an integer between 1 and 200")
        raw = self._client._get(
            f"/v1/experiences/{_segment(experience_id)}/updates", {"limit": str(limit)}
        )
        return [_sanitize_update_item(row) for row in (raw.get("updates") or []) if isinstance(row, dict)]

    def files(self, experience_id: str) -> List[Dict[str, Any]]:
        from .client import _segment

        raw = self._client._get(f"/v1/experiences/{_segment(experience_id)}/files")
        return [_sanitize_file(row) for row in (raw.get("files") or []) if isinstance(row, dict)]

    def upload_file(
        self,
        experience_id: str,
        path: PathLike,
        *,
        kind: str = "data",
        name: Optional[str] = None,
    ) -> Dict[str, Any]:
        from .client import _content_type, _local_file, _safe_link, _segment

        if kind not in ("data", "context"):
            raise SpineError("kind must be 'data' or 'context'")
        path_str = os.fspath(path)
        size = _local_file(path_str)
        file_name = name or os.path.basename(path_str)
        base = f"/v1/experiences/{_segment(experience_id)}/files"
        reserved = self._client._request(
            "POST",
            base,
            body={
                "name": file_name,
                "kind": kind,
                "size_bytes": size,
                "content_type": _content_type(file_name),
            },
        )
        file_record = reserved["file"]
        file_id = file_record.get("file_id") or file_record["id"]
        try:
            upload = reserved["upload"]
            _safe_link(upload["url"])
            blocked_headers = {
                "content-length",
                "authorization",
                "x-api-key",
                "cookie",
                "proxy-authorization",
            }
            headers = {
                k: v for k, v in upload["headers"].items() if k.lower() not in blocked_headers
            }
            with open(path_str, "rb") as source:
                request = urllib.request.Request(
                    upload["url"], data=source, headers=headers, method="PUT"
                )
                request.add_header("Content-Length", str(size))
                with self._client._opener.open(request, timeout=max(self._client.timeout, 600.0)):
                    pass
            completed = self._client._request("POST", f"{base}/{_segment(file_id)}/complete")
            return _sanitize_file(completed)
        except Exception as error:
            try:
                self._client._request("DELETE", f"{base}/{_segment(file_id)}")
            except SpineError:
                pass
            if isinstance(error, SpineError):
                raise
            if isinstance(error, urllib.error.HTTPError):
                raise APIError(
                    f"Could not upload {file_name}: upload link answered HTTP {error.code}",
                    status=error.code,
                ) from None
            if isinstance(error, urllib.error.URLError):
                raise APIError(
                    f"Could not upload {file_name}: upload transport failed ({type(error.reason).__name__})"
                ) from None
            raise APIError(
                f"Could not upload {file_name}: upload failed ({type(error).__name__})"
            ) from None

    def delete_file(self, experience_id: str, file_id: str) -> None:
        from .client import _segment

        self._client._request(
            "DELETE", f"/v1/experiences/{_segment(experience_id)}/files/{_segment(file_id)}"
        )

    def set_state(
        self,
        experience_id: str,
        *,
        action: Optional[str] = None,
        auto_serve: Optional[bool] = None,
        auto_resume_on_update: Optional[bool] = None,
        budget_cap_gpu_hours: Any = _UNSET,
        default_run_gpu_hours: Optional[Union[int, float, Decimal, str]] = None,
        idle_sleep_hours: Any = _UNSET,
    ) -> ExperienceStatus:
        from .client import _segment

        body: Dict[str, Any] = {}
        if action is not None:
            if action not in EXPERIENCE_ACTIONS:
                raise SpineError(f"action must be one of {', '.join(sorted(EXPERIENCE_ACTIONS))}")
            body["action"] = action
        if auto_serve is not None:
            if not isinstance(auto_serve, bool):
                raise SpineError("auto_serve must be a boolean")
            body["auto_serve"] = auto_serve
        if auto_resume_on_update is not None:
            if not isinstance(auto_resume_on_update, bool):
                raise SpineError("auto_resume_on_update must be a boolean")
            body["auto_resume_on_update"] = auto_resume_on_update
        if budget_cap_gpu_hours is not _UNSET:
            body["budget_cap_gpu_hours"] = (
                None
                if budget_cap_gpu_hours is None
                else _validate_hours(budget_cap_gpu_hours, "budget_cap_gpu_hours", 100_000.0)
            )
        if default_run_gpu_hours is not None:
            body["default_run_gpu_hours"] = _validate_hours(
                default_run_gpu_hours, "default_run_gpu_hours", 1000.0
            )
        if idle_sleep_hours is not _UNSET:
            if idle_sleep_hours is not None and (
                isinstance(idle_sleep_hours, bool)
                or not isinstance(idle_sleep_hours, int)
                or not (1 <= idle_sleep_hours <= 8760)
            ):
                raise SpineError("idle_sleep_hours must be an integer between 1 and 8760, or None")
            body["idle_sleep_hours"] = idle_sleep_hours
        if not body:
            raise SpineError("provide an action or at least one state setting")
        raw = self._client._request(
            "POST", f"/v1/experiences/{_segment(experience_id)}/state", body=body
        )
        return ExperienceStatus.from_raw(raw)

    def pause(self, experience_id: str) -> ExperienceStatus:
        return self.set_state(experience_id, action="pause")

    def resume(
        self, experience_id: str, *, budget_cap_gpu_hours: Any = _UNSET
    ) -> ExperienceStatus:
        return self.set_state(
            experience_id, action="resume", budget_cap_gpu_hours=budget_cap_gpu_hours
        )

    def archive(self, experience_id: str) -> ExperienceStatus:
        return self.set_state(experience_id, action="archive")

    def unarchive(self, experience_id: str) -> ExperienceStatus:
        return self.set_state(experience_id, action="unarchive")

    def serve(self, experience_id: str) -> ExperienceStatus:
        return self.set_state(experience_id, action="serve")

    def stop_serving(self, experience_id: str) -> ExperienceStatus:
        return self.set_state(experience_id, action="stop_serving")

    def wait_ready(
        self,
        experience_id: str,
        *,
        interval: float = 3.0,
        timeout: Optional[float] = None,
        on_status: Optional[Callable[[ExperienceStatus], None]] = None,
        wait_for_live: bool = True,
    ) -> ExperienceStatus:
        deadline = None if timeout is None else time.monotonic() + timeout
        seen: Any = None
        while True:
            st = self.status(experience_id)
            key = (st.stage, st.progress_percent, st.summary, st.serving.status)
            if key != seen and on_status is not None:
                on_status(st)
            seen = key
            settled = (
                st.stage in ("needs_input", "paused", "archived", "error")
                or (
                    st.stage == "ready"
                    and not (wait_for_live and st.auto_serve and st.serving.status == "starting")
                )
            )
            if settled:
                return st
            if deadline is not None and time.monotonic() >= deadline:
                raise SpineError(
                    f"Experience {experience_id} did not settle within {timeout} seconds"
                )
            time.sleep(max(0.05, interval))

    def decide(
        self,
        experience_id: str,
        state: Dict[str, Any],
        *,
        taken: Any = None,
        effort: Optional[str] = None,
        session_id: Optional[str] = None,
        reset_session: Optional[bool] = None,
        feedback: Optional[Mapping[str, Any]] = None,
    ) -> Dict[str, Any]:
        from .client import _segment, _validate_feedback, _validate_session_id

        if not isinstance(state, dict):
            raise SpineError("state must be a dictionary matching interface.input_schema")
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
        raw = self._client._request(
            "POST", f"/v1/experiences/{_segment(experience_id)}/decide", body=body
        )
        return _sanitize_experience_decision(raw)

    def ask(self, experience_id: str, question: str) -> Dict[str, Any]:
        from .client import _segment

        cleaned = _validate_non_blank(question, "question", 8000)
        raw = self._client._request(
            "POST",
            f"/v1/experiences/{_segment(experience_id)}/ask",
            body={"question": cleaned},
            timeout=max(self._client.timeout, 180.0),
        )
        return _sanitize_ask_experience(raw)
