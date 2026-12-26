"""External data importers for Spine: Langfuse, LangSmith and Hugging Face.

Provider credentials stay on this machine and are sent only to the configured
provider host over HTTPS (or loopback HTTP for local testing), never to the
Spine API or storage upload links.

Only the standard library is used.
"""

from __future__ import annotations

import base64
import json
import math
import os
import re
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass, field
from datetime import datetime
from typing import Any, Dict, Iterable, List, Mapping, Optional, Sequence, Tuple, Union

from .errors import APIError, SpineError

DEFAULT_LANGFUSE_HOST = "https://cloud.langfuse.com"
DEFAULT_LANGSMITH_HOST = "https://api.smith.langchain.com"
DEFAULT_HF_HOST = "https://datasets-server.huggingface.co"

_LOCAL_HOSTS = {"localhost", "127.0.0.1", "::1"}
_MAX_TRACE_LIMIT = 10_000
_MAX_HF_LIMIT = 50_000
_UUID_RE = re.compile(r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$")

PathLike = Union[str, os.PathLike]


@dataclass
class ImportResult:
    """Normalized records, summary and destination metadata from an import."""

    source: str
    records: List[Dict[str, Any]]
    data_filename: str
    summary_filename: str
    summary_markdown: str
    stats: Dict[str, Any]
    files: List[Dict[str, Any]] = field(default_factory=list)
    output_path: Optional[str] = None


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args: Any, **kwargs: Any) -> None:
        return None


def _external_base(url: str, label: str) -> str:
    cleaned = url.strip().rstrip("/")
    parts = urllib.parse.urlsplit(cleaned)
    if parts.scheme not in ("http", "https") or not parts.hostname:
        raise SpineError(f"The {label} URL is not valid: {url}")
    if parts.scheme == "http" and parts.hostname not in _LOCAL_HOSTS and not parts.hostname.endswith(".localhost"):
        raise SpineError(
            f"Refusing to connect to {label} over an unencrypted link; use https"
        )
    return cleaned


def _env_nonempty(name: str) -> Optional[str]:
    val = os.environ.get(name, "").strip()
    return val or None


def _normalize_timestamp(raw: Optional[str], label: str) -> Optional[str]:
    if raw is None:
        return None
    text = raw.strip()
    if len(text) == 10:
        candidate = f"{text}T00:00:00Z"
        try:
            datetime.fromisoformat(candidate.replace("Z", "+00:00"))
            return candidate
        except ValueError:
            pass
    try:
        datetime.fromisoformat(text.replace("Z", "+00:00"))
        return text
    except ValueError:
        raise SpineError(
            f"Invalid {label} timestamp '{raw}': use YYYY-MM-DD or RFC 3339 (e.g. 2026-12-01T00:00:00Z)"
        ) from None


def _parse_min_scores(
    min_scores: Optional[Union[Mapping[str, float], Sequence[Tuple[str, float]]]],
) -> List[Tuple[str, float]]:
    if not min_scores:
        return []
    pairs = min_scores.items() if isinstance(min_scores, Mapping) else min_scores
    out: List[Tuple[str, float]] = []
    for key, threshold in pairs:
        k = str(key).strip()
        if not k:
            raise SpineError("Score filter key must not be empty")
        val = float(threshold)
        if not math.isfinite(val):
            raise SpineError(f"Score threshold for '{k}' must be finite")
        out.append((k, val))
    return out


def _plain_name(name: str) -> bool:
    return bool(name) and name not in (".", "..") and not any(c in name for c in ("/", "\\", "\0"))


def _summary_name_for(data_filename: str) -> str:
    stem, _, _ = data_filename.rpartition(".")
    base = stem if stem else data_filename
    return f"{base}_summary.md"


def _sanitize_stem(raw: str) -> str:
    out: List[str] = []
    prev_sep = False
    for ch in raw:
        if ch.isascii() and ch.isalnum():
            out.append(ch.lower())
            prev_sep = False
        elif not prev_sep and out:
            out.append("_")
            prev_sep = True
    cleaned = "".join(out).strip("_")[:60]
    return cleaned or "dataset"


def serialize_jsonl(records: Sequence[Mapping[str, Any]]) -> str:
    return "".join(json.dumps(record, ensure_ascii=False) + "\n" for record in records)


def _request_json(
    method: str,
    base: str,
    path: str,
    *,
    query: Optional[Sequence[Tuple[str, str]]] = None,
    body: Any = None,
    headers: Optional[Mapping[str, str]] = None,
    provider: str,
    timeout: float = 30.0,
) -> Any:
    url = base + path
    if query:
        url += "?" + urllib.parse.urlencode(list(query))
    from . import __version__

    req_headers: Dict[str, str] = {
        "Accept": "application/json",
        "User-Agent": f"spine-python/{__version__}",
    }
    if headers:
        req_headers.update(headers)
    payload: Optional[bytes] = None
    if body is not None:
        payload = json.dumps(body).encode("utf-8")
        req_headers["Content-Type"] = "application/json"

    req = urllib.request.Request(url, data=payload, headers=req_headers, method=method)
    opener = urllib.request.build_opener(_NoRedirect)
    try:
        with opener.open(req, timeout=timeout) as resp:
            raw = resp.read()
            if not (200 <= resp.status < 300):
                raise APIError(f"{provider} answered HTTP {resp.status}", status=resp.status)
    except urllib.error.HTTPError as err:
        snippet = err.read(240).decode("utf-8", errors="replace").strip()
        msg = f"{provider} request failed (HTTP {err.code})"
        if snippet:
            msg = f"{msg}: {snippet}"
        raise APIError(msg, status=err.code, detail=snippet or None) from None
    except (urllib.error.URLError, OSError) as err:
        reason = getattr(err, "reason", err)
        raise APIError(f"Could not reach {provider} at {base}: {reason}") from None

    try:
        return json.loads(raw)
    except ValueError:
        raise APIError(f"{provider} returned a response that is not JSON") from None


def _value_char_len(value: Any) -> int:
    if value is None:
        return 0
    if isinstance(value, str):
        return len(value)
    return len(json.dumps(value, ensure_ascii=False))


def _build_io_summary(inp: Any, out: Any, has_correction: bool) -> Dict[str, Any]:
    summary: Dict[str, Any] = {
        "input_chars": _value_char_len(inp),
        "output_chars": _value_char_len(out),
    }
    if isinstance(inp, dict):
        summary["input_keys"] = list(inp.keys())[:16]
    if isinstance(out, dict):
        summary["output_keys"] = list(out.keys())[:16]
    summary["has_correction"] = has_correction
    return summary


def _ts_diff_ms(start: Optional[str], end: Optional[str]) -> Optional[float]:
    if not start or not end:
        return None
    try:
        t0 = datetime.fromisoformat(start.replace("Z", "+00:00"))
        t1 = datetime.fromisoformat(end.replace("Z", "+00:00"))
        diff = (t1 - t0).total_seconds() * 1000.0
        return round(diff, 2) if diff >= 0.0 else None
    except ValueError:
        return None


def _matches_trace_filters(
    record: Mapping[str, Any],
    only_scored: bool,
    min_scores: Sequence[Tuple[str, float]],
) -> bool:
    scores = record.get("scores")
    if not isinstance(scores, dict):
        scores = {}
    if only_scored and not scores:
        return False
    for key, threshold in min_scores:
        val = scores.get(key)
        if not isinstance(val, (int, float)) or isinstance(val, bool):
            return False
        if float(val) < threshold:
            return False
    return True


def _summarize_traces(
    source: str,
    host: str,
    scanned: int,
    records: Sequence[Mapping[str, Any]],
    include_io: bool,
) -> Tuple[str, Dict[str, Any]]:
    score_counts: Dict[str, int] = {}
    score_sums: Dict[str, Tuple[float, int]] = {}
    span_counts: Dict[str, int] = {}
    model_counts: Dict[str, int] = {}
    tag_counts: Dict[str, int] = {}
    latencies: List[float] = []
    total_cost = 0.0
    cost_count = 0
    total_spans = 0
    scored_records = 0
    corrections = 0

    for rec in records:
        scores = rec.get("scores") or {}
        if scores:
            scored_records += 1
        for k, v in scores.items():
            score_counts[k] = score_counts.get(k, 0) + 1
            if isinstance(v, (int, float)) and not isinstance(v, bool):
                s, n = score_sums.get(k, (0.0, 0))
                score_sums[k] = (s + float(v), n + 1)
        if (rec.get("io_summary") or {}).get("has_correction"):
            corrections += 1
        metrics = rec.get("metrics") or {}
        if isinstance(metrics.get("latency_ms"), (int, float)):
            latencies.append(float(metrics["latency_ms"]))
        if isinstance(metrics.get("cost_usd"), (int, float)):
            total_cost += float(metrics["cost_usd"])
            cost_count += 1
        spans = rec.get("spans") or []
        total_spans += len(spans)
        for sp in spans:
            label = f"{sp.get('type', 'span')}:{sp.get('name', '(unnamed)')}"
            span_counts[label] = span_counts.get(label, 0) + 1
            if sp.get("model"):
                m = str(sp["model"])
                model_counts[m] = model_counts.get(m, 0) + 1
        for tag in rec.get("tags") or []:
            t = str(tag)
            tag_counts[t] = tag_counts.get(t, 0) + 1

    mean_latency = round(sum(latencies) / len(latencies), 2) if latencies else None
    lines = [
        f"# Imported {source} traces",
        "",
        f"- **Source:** `{source}` (`{host}`)",
        f"- **Imported traces:** {len(records)} (scanned {scanned})",
        f"- **Scored traces:** {scored_records}, **Corrections:** {corrections}, **Total child spans:** {total_spans}",
    ]
    if mean_latency is not None:
        lines.append(f"- **Mean latency:** {mean_latency} ms")
    if cost_count:
        lines.append(f"- **Total reported cost:** ${total_cost:.6f} across {cost_count} traces")
    lines.append(
        "- **Raw IO payloads:** "
        + ("included (include_io=True)" if include_io else "omitted by default for privacy (io_summary lengths preserved)")
    )
    if score_counts:
        lines += ["", "## Observed scores", "", "| Score | Count | Mean |", "| --- | ---: | ---: |"]
        for k in sorted(score_counts):
            s, n = score_sums.get(k, (0.0, 0))
            mean_str = f"{s / n:.4f}" if n else "—"
            lines.append(f"| `{k}` | {score_counts[k]} | {mean_str} |")
    if span_counts:
        lines += ["", "## Observed spans (decision/tool steps)", "", "| Span | Count |", "| --- | ---: |"]
        for sp, c in sorted(span_counts.items(), key=lambda kv: (-kv[1], kv[0]))[:20]:
            lines.append(f"| `{sp}` | {c} |")
    if model_counts:
        lines += ["", "## Observed models", "", "| Model | Count |", "| --- | ---: |"]
        for m, c in sorted(model_counts.items(), key=lambda kv: (-kv[1], kv[0]))[:15]:
            lines.append(f"| `{m}` | {c} |")
    if tag_counts:
        top_tags = ", ".join(
            f"`{t}` ({c})" for t, c in sorted(tag_counts.items(), key=lambda kv: (-kv[1], kv[0]))[:20]
        )
        lines += ["", "## Tags", "", top_tags]

    stats = {
        "source": source,
        "scanned": scanned,
        "imported": len(records),
        "scored": scored_records,
        "corrections": corrections,
        "spans": total_spans,
        "include_io": include_io,
        "score_keys": sorted(score_counts.keys()),
        "models": sorted(model_counts.keys()),
        "mean_latency_ms": mean_latency,
    }
    return "\n".join(lines) + "\n", stats


# ------------------------------------------------------------------ Langfuse


def _normalize_langfuse_trace(trace: Mapping[str, Any], include_io: bool) -> Dict[str, Any]:
    scores_map: Dict[str, Any] = {}
    expected_output: Any = None
    has_correction = False
    for score in trace.get("scores") or []:
        if not isinstance(score, dict):
            continue
        if str(score.get("dataType") or "").upper() == "CORRECTION":
            has_correction = True
            for candidate in ("stringValue", "comment", "value"):
                if score.get(candidate) is not None:
                    expected_output = score[candidate]
                    break
            continue
        name = score.get("name")
        if not isinstance(name, str):
            continue
        val = score.get("value")
        if isinstance(val, bool):
            scores_map[name] = 1.0 if val else 0.0
        elif isinstance(val, (int, float)):
            scores_map[name] = val
        elif isinstance(score.get("stringValue"), str):
            scores_map[name] = score["stringValue"]

    spans: List[Dict[str, Any]] = []
    in_tok = out_tok = tot_tok = 0
    has_tokens = False
    sum_cost = 0.0
    has_span_cost = False
    for obs in trace.get("observations") or []:
        if not isinstance(obs, dict):
            continue
        span: Dict[str, Any] = {
            "type": str(obs.get("type") or "span").lower(),
            "status": str(obs.get("level") or "default").lower(),
        }
        if isinstance(obs.get("name"), str):
            span["name"] = obs["name"]
        if isinstance(obs.get("model"), str):
            span["model"] = obs["model"]
        lat_ms = (
            round(float(obs["latency"]) * 1000.0, 2)
            if isinstance(obs.get("latency"), (int, float))
            else _ts_diff_ms(obs.get("startTime"), obs.get("endTime"))
        )
        if lat_ms is not None:
            span["latency_ms"] = lat_ms
        usage = obs.get("usageDetails") or obs.get("usage")
        if isinstance(usage, dict):
            i_v = next((usage[k] for k in ("input", "promptTokens", "inputTokens") if isinstance(usage.get(k), int)), None)
            o_v = next((usage[k] for k in ("output", "completionTokens", "outputTokens") if isinstance(usage.get(k), int)), None)
            t_v = next((usage[k] for k in ("total", "totalTokens") if isinstance(usage.get(k), int)), None)
            if t_v is None and i_v is not None and o_v is not None:
                t_v = i_v + o_v
            if i_v is not None:
                span["input_tokens"] = i_v
                in_tok += i_v
                has_tokens = True
            if o_v is not None:
                span["output_tokens"] = o_v
                out_tok += o_v
                has_tokens = True
            if t_v is not None:
                span["total_tokens"] = t_v
                tot_tok += t_v
                has_tokens = True
        cost = next(
            (float(obs[k]) for k in ("calculatedTotalCost", "totalCost") if isinstance(obs.get(k), (int, float))),
            None,
        )
        if cost is not None:
            span["cost_usd"] = round(cost, 6)
            sum_cost += cost
            has_span_cost = True
        if include_io:
            if obs.get("input") is not None:
                span["input"] = obs["input"]
            if obs.get("output") is not None:
                span["output"] = obs["output"]
        spans.append(span)

    metrics: Dict[str, Any] = {}
    if isinstance(trace.get("latency"), (int, float)):
        metrics["latency_ms"] = round(float(trace["latency"]) * 1000.0, 2)
    if has_tokens:
        metrics["input_tokens"] = in_tok
        metrics["output_tokens"] = out_tok
        metrics["total_tokens"] = tot_tok if tot_tok > 0 else (in_tok + out_tok)
    if isinstance(trace.get("totalCost"), (int, float)):
        metrics["cost_usd"] = round(float(trace["totalCost"]), 6)
    elif has_span_cost:
        metrics["cost_usd"] = round(sum_cost, 6)

    metadata: Dict[str, Any] = dict(trace["metadata"]) if isinstance(trace.get("metadata"), dict) else {}
    for src, dst in (("environment", "environment"), ("release", "release"), ("version", "version"), ("userId", "user_id")):
        if isinstance(trace.get(src), str) and trace[src]:
            metadata.setdefault(dst, trace[src])

    record: Dict[str, Any] = {
        "record_type": "trace",
        "source": "langfuse",
    }
    if isinstance(trace.get("id"), str):
        record["trace_id"] = trace["id"]
    if isinstance(trace.get("sessionId"), str):
        record["session_id"] = trace["sessionId"]
    if isinstance(trace.get("timestamp"), str):
        record["timestamp"] = trace["timestamp"]
    if isinstance(trace.get("name"), str):
        record["name"] = trace["name"]
    record["tags"] = [t for t in (trace.get("tags") or []) if isinstance(t, str)]
    record["metadata"] = metadata
    record["metrics"] = metrics
    record["scores"] = scores_map
    record["spans"] = spans
    record["io_summary"] = _build_io_summary(trace.get("input"), trace.get("output"), has_correction)
    if include_io:
        if trace.get("input") is not None:
            record["input"] = trace["input"]
        if trace.get("output") is not None:
            record["output"] = trace["output"]
        if expected_output is not None:
            record["expected_output"] = expected_output
    return record


def import_langfuse(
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
    output: Optional[PathLike] = None,
    timeout: float = 30.0,
) -> ImportResult:
    """Pull and normalize traces, child spans and scores from Langfuse."""
    pub = (public_key or "").strip() or _env_nonempty("LANGFUSE_PUBLIC_KEY")
    sec = (secret_key or "").strip() or _env_nonempty("LANGFUSE_SECRET_KEY")
    if not pub:
        raise SpineError("Langfuse public key is missing; set LANGFUSE_PUBLIC_KEY or pass public_key")
    if not sec:
        raise SpineError("Langfuse secret key is missing; set LANGFUSE_SECRET_KEY or pass secret_key")
    if not (1 <= limit <= _MAX_TRACE_LIMIT):
        raise SpineError(f"limit must be between 1 and {_MAX_TRACE_LIMIT}")

    base = _external_base(host or _env_nonempty("LANGFUSE_HOST") or DEFAULT_LANGFUSE_HOST, "Langfuse")
    from_ts = _normalize_timestamp(from_time, "from_time")
    to_ts = _normalize_timestamp(to_time, "to_time")
    thresholds = _parse_min_scores(min_scores)
    token = base64.b64encode(f"{pub}:{sec}".encode("utf-8")).decode("ascii")
    headers = {"Authorization": f"Basic {token}"}
    tag_list = list(tags)

    records: List[Dict[str, Any]] = []
    scanned = 0
    page = 1
    while len(records) < limit:
        page_limit = max(20, min(100, limit - len(records)))
        query: List[Tuple[str, str]] = [("page", str(page)), ("limit", str(page_limit))]
        for t in tag_list:
            query.append(("tags", t))
        if environment:
            query.append(("environment", environment))
        if trace_name:
            query.append(("name", trace_name))
        if user_id:
            query.append(("userId", user_id))
        if session_id:
            query.append(("sessionId", session_id))
        if from_ts:
            query.append(("fromTimestamp", from_ts))
        if to_ts:
            query.append(("toTimestamp", to_ts))

        payload = _request_json(
            "GET", base, "/api/public/traces", query=query, headers=headers, provider="Langfuse", timeout=timeout
        )
        items = payload.get("data") if isinstance(payload, dict) else None
        if not isinstance(items, list):
            raise APIError("Langfuse returned an unexpected response from GET /api/public/traces")
        if not items:
            break

        for item in items:
            if len(records) >= limit:
                break
            if not isinstance(item, dict):
                continue
            scanned += 1
            needs_detail = (
                fetch_observations
                and isinstance(item.get("id"), str)
                and (
                    any(isinstance(x, str) for x in (item.get("observations") or []))
                    or any(isinstance(x, str) for x in (item.get("scores") or []))
                )
            )
            detail = item
            if needs_detail:
                try:
                    detail = _request_json(
                        "GET",
                        base,
                        f"/api/public/traces/{urllib.parse.quote(item['id'], safe='')}",
                        headers=headers,
                        provider="Langfuse",
                        timeout=timeout,
                    )
                except SpineError:
                    detail = item
            normalized = _normalize_langfuse_trace(detail, include_io)
            if _matches_trace_filters(normalized, only_scored, thresholds):
                records.append(normalized)

        meta = payload.get("meta") if isinstance(payload, dict) else None
        total_pages = meta.get("totalPages") if isinstance(meta, dict) else None
        if (isinstance(total_pages, int) and page >= total_pages) or len(items) < page_limit:
            break
        page += 1

    if not records:
        raise SpineError(f"No Langfuse traces matched (scanned {scanned} trace(s) from {base})")

    data_name = file_name or "langfuse_traces.jsonl"
    if not _plain_name(data_name):
        raise SpineError(f"Invalid file_name '{data_name}': use a plain file name with no slashes")
    summary_md, stats = _summarize_traces("langfuse", base, scanned, records, include_io)
    result = ImportResult(
        source="langfuse",
        records=records,
        data_filename=data_name,
        summary_filename=_summary_name_for(data_name),
        summary_markdown=summary_md,
        stats=stats,
    )
    if output is not None:
        result.output_path = _write_local(output, records)
    return result


# ----------------------------------------------------------------- LangSmith


def _normalize_langsmith_run(
    run: Mapping[str, Any],
    children: Sequence[Mapping[str, Any]],
    feedback: Sequence[Mapping[str, Any]],
    include_io: bool,
) -> Dict[str, Any]:
    scores_map: Dict[str, Any] = {}
    expected_output: Any = None
    has_correction = False
    for fb in feedback:
        if fb.get("correction") is not None:
            has_correction = True
            expected_output = fb["correction"]
        key = fb.get("key")
        if not isinstance(key, str):
            continue
        score = fb.get("score")
        if isinstance(score, bool):
            scores_map[key] = 1.0 if score else 0.0
        elif isinstance(score, (int, float)):
            scores_map[key] = score
        elif fb.get("value") is not None:
            scores_map[key] = fb["value"]

    spans: List[Dict[str, Any]] = []
    for child in children:
        extra_meta = (child.get("extra") or {}).get("metadata") if isinstance(child.get("extra"), dict) else {}
        span: Dict[str, Any] = {
            "type": str(child.get("run_type") or "chain").lower(),
            "status": "error" if child.get("error") is not None else str(child.get("status") or "ok"),
        }
        if isinstance(child.get("name"), str):
            span["name"] = child["name"]
        if isinstance(extra_meta, dict):
            model = extra_meta.get("ls_model_name") or extra_meta.get("model")
            if isinstance(model, str):
                span["model"] = model
        lat_ms = _ts_diff_ms(child.get("start_time"), child.get("end_time"))
        if lat_ms is not None:
            span["latency_ms"] = lat_ms
        for src, dst in (("prompt_tokens", "input_tokens"), ("completion_tokens", "output_tokens"), ("total_tokens", "total_tokens")):
            if isinstance(child.get(src), int):
                span[dst] = child[src]
        if isinstance(child.get("total_cost"), (int, float)):
            span["cost_usd"] = round(float(child["total_cost"]), 6)
        if include_io:
            if child.get("inputs") is not None:
                span["input"] = child["inputs"]
            if child.get("outputs") is not None:
                span["output"] = child["outputs"]
        spans.append(span)

    metrics: Dict[str, Any] = {}
    lat_ms = _ts_diff_ms(run.get("start_time"), run.get("end_time"))
    if lat_ms is not None:
        metrics["latency_ms"] = lat_ms
    for src, dst in (("prompt_tokens", "input_tokens"), ("completion_tokens", "output_tokens"), ("total_tokens", "total_tokens")):
        if isinstance(run.get(src), int):
            metrics[dst] = run[src]
    if isinstance(run.get("total_cost"), (int, float)):
        metrics["cost_usd"] = round(float(run["total_cost"]), 6)

    extra = run.get("extra") if isinstance(run.get("extra"), dict) else {}
    metadata: Dict[str, Any] = dict(extra["metadata"]) if isinstance(extra.get("metadata"), dict) else {}
    if isinstance(run.get("run_type"), str):
        metadata.setdefault("run_type", run["run_type"])
    if isinstance(run.get("status"), str):
        metadata.setdefault("status", run["status"])

    session_id = next(
        (metadata[k] for k in ("thread_id", "conversation_id", "session_id") if isinstance(metadata.get(k), str)),
        None,
    )
    record: Dict[str, Any] = {"record_type": "trace", "source": "langsmith"}
    if isinstance(run.get("id"), str):
        record["trace_id"] = run["id"]
    if session_id:
        record["session_id"] = session_id
    if isinstance(run.get("start_time"), str):
        record["timestamp"] = run["start_time"]
    if isinstance(run.get("name"), str):
        record["name"] = run["name"]
    record["tags"] = [t for t in (run.get("tags") or []) if isinstance(t, str)]
    record["metadata"] = metadata
    record["metrics"] = metrics
    record["scores"] = scores_map
    record["spans"] = spans
    record["io_summary"] = _build_io_summary(run.get("inputs"), run.get("outputs"), has_correction)
    if include_io:
        if run.get("inputs") is not None:
            record["input"] = run["inputs"]
        if run.get("outputs") is not None:
            record["output"] = run["outputs"]
        if expected_output is not None:
            record["expected_output"] = expected_output
    return record


def import_langsmith(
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
    output: Optional[PathLike] = None,
    timeout: float = 30.0,
) -> ImportResult:
    """Pull and normalize root runs, child spans and feedback from LangSmith."""
    key = (api_key or "").strip() or _env_nonempty("LANGSMITH_API_KEY")
    if not key:
        raise SpineError("LangSmith API key is missing; set LANGSMITH_API_KEY or pass api_key")
    if not (1 <= limit <= _MAX_TRACE_LIMIT):
        raise SpineError(f"limit must be between 1 and {_MAX_TRACE_LIMIT}")

    base = _external_base(host or _env_nonempty("LANGSMITH_ENDPOINT") or DEFAULT_LANGSMITH_HOST, "LangSmith")
    from_ts = _normalize_timestamp(from_time, "from_time")
    to_ts = _normalize_timestamp(to_time, "to_time")
    thresholds = _parse_min_scores(min_scores)
    headers = {"X-Api-Key": key}
    required_tags = set(tags)

    session_id: Optional[str] = None
    if project:
        if _UUID_RE.match(project):
            session_id = project
        else:
            sessions = _request_json(
                "GET", base, "/api/v1/sessions", query=[("name", project)], headers=headers, provider="LangSmith", timeout=timeout
            )
            if isinstance(sessions, list) and sessions:
                match = next((s for s in sessions if isinstance(s, dict) and s.get("name") == project), sessions[0])
                if isinstance(match, dict) and isinstance(match.get("id"), str):
                    session_id = match["id"]
            if not session_id:
                raise SpineError(f"LangSmith project '{project}' was not found")

    raw_runs: List[Dict[str, Any]] = []
    cursor: Optional[str] = None
    while len(raw_runs) < limit:
        page_limit = max(20, min(100, limit - len(raw_runs)))
        body: Dict[str, Any] = {"is_root": True, "limit": page_limit}
        if session_id:
            body["session"] = [session_id]
        if filter_expr:
            body["filter"] = filter_expr
        if from_ts:
            body["start_time"] = from_ts
        if to_ts:
            body["end_time"] = to_ts
        if cursor:
            body["cursor"] = cursor
        payload = _request_json(
            "POST", base, "/api/v1/runs/query", body=body, headers=headers, provider="LangSmith", timeout=timeout
        )
        runs = payload.get("runs") if isinstance(payload, dict) else None
        if not isinstance(runs, list):
            raise APIError("LangSmith returned an unexpected response from POST /api/v1/runs/query")
        if not runs:
            break
        for run in runs:
            if len(raw_runs) >= limit:
                break
            if not isinstance(run, dict):
                continue
            present_tags = set(t for t in (run.get("tags") or []) if isinstance(t, str))
            if required_tags <= present_tags:
                raw_runs.append(run)
        cursor = payload.get("cursor") if isinstance(payload.get("cursor"), str) and payload.get("cursor") else None
        if not cursor:
            break

    feedback_by_run: Dict[str, List[Dict[str, Any]]] = {}
    run_ids = [r["id"] for r in raw_runs if isinstance(r.get("id"), str)]
    for i in range(0, len(run_ids), 50):
        batch = run_ids[i : i + 50]
        query = [("run", rid) for rid in batch] + [("limit", "100")]
        try:
            fb_items = _request_json(
                "GET", base, "/api/v1/feedback", query=query, headers=headers, provider="LangSmith", timeout=timeout
            )
            if isinstance(fb_items, list):
                for fb in fb_items:
                    if isinstance(fb, dict) and isinstance(fb.get("run_id"), str):
                        feedback_by_run.setdefault(fb["run_id"], []).append(fb)
        except SpineError:
            pass

    records: List[Dict[str, Any]] = []
    for run in raw_runs:
        rid = run.get("id")
        children: List[Dict[str, Any]] = []
        if fetch_children and isinstance(rid, str):
            cbody: Dict[str, Any] = {"trace": rid, "is_root": False, "limit": 100}
            if session_id:
                cbody["session"] = [session_id]
            try:
                cpayload = _request_json(
                    "POST", base, "/api/v1/runs/query", body=cbody, headers=headers, provider="LangSmith", timeout=timeout
                )
                if isinstance(cpayload, dict) and isinstance(cpayload.get("runs"), list):
                    children = [c for c in cpayload["runs"] if isinstance(c, dict)]
            except SpineError:
                pass
        normalized = _normalize_langsmith_run(run, children, feedback_by_run.get(str(rid), ()), include_io)
        if _matches_trace_filters(normalized, only_scored, thresholds):
            records.append(normalized)

    if not records:
        raise SpineError(f"No LangSmith runs matched (scanned {len(raw_runs)} root run(s) from {base})")

    data_name = file_name or "langsmith_runs.jsonl"
    if not _plain_name(data_name):
        raise SpineError(f"Invalid file_name '{data_name}': use a plain file name with no slashes")
    summary_md, stats = _summarize_traces("langsmith", base, len(raw_runs), records, include_io)
    result = ImportResult(
        source="langsmith",
        records=records,
        data_filename=data_name,
        summary_filename=_summary_name_for(data_name),
        summary_markdown=summary_md,
        stats=stats,
    )
    if output is not None:
        result.output_path = _write_local(output, records)
    return result


# -------------------------------------------------------------- Hugging Face


def import_huggingface(
    dataset: str,
    *,
    config: Optional[str] = None,
    split: Optional[str] = None,
    offset: int = 0,
    limit: int = 1000,
    host: Optional[str] = None,
    token: Optional[str] = None,
    file_name: Optional[str] = None,
    output: Optional[PathLike] = None,
    timeout: float = 30.0,
) -> ImportResult:
    """Import rows from a Hugging Face Hub dataset split via the Datasets Server API."""
    repo = dataset.strip()
    if not repo or any(c.isspace() or ord(c) < 32 for c in repo) or ".." in repo:
        raise SpineError("Pass a Hugging Face dataset identifier such as 'gradiated/yoda'")
    if offset < 0:
        raise SpineError("offset must be 0 or greater")
    if not (1 <= limit <= _MAX_HF_LIMIT):
        raise SpineError(f"limit must be between 1 and {_MAX_HF_LIMIT}")

    base = _external_base(host or _env_nonempty("HF_DATASETS_SERVER_URL") or DEFAULT_HF_HOST, "Hugging Face Datasets Server")
    tok = (token or "").strip() or _env_nonempty("HF_TOKEN")
    headers = {"Authorization": f"Bearer {tok}"} if tok else {}

    resolved_config, resolved_split = config, split
    if not resolved_config or not resolved_split:
        splits_payload = _request_json(
            "GET", base, "/splits", query=[("dataset", repo)], headers=headers, provider="Hugging Face Datasets Server", timeout=timeout
        )
        entries = splits_payload.get("splits") if isinstance(splits_payload, dict) else None
        if not isinstance(entries, list):
            raise APIError("Hugging Face returned an unexpected response from GET /splits")
        pairs = [
            (e["config"], e["split"])
            for e in entries
            if isinstance(e, dict) and isinstance(e.get("config"), str) and isinstance(e.get("split"), str)
        ]
        if not pairs:
            raise SpineError(f"No splits found for Hugging Face dataset '{repo}'")
        wanted_split = resolved_split or "train"
        matched = next(
            ((c, s) for c, s in pairs if (resolved_config is None or c == resolved_config) and s == wanted_split),
            None,
        )
        if matched is None and resolved_split is None:
            matched = next(((c, s) for c, s in pairs if resolved_config is None or c == resolved_config), None)
        if matched is None:
            avail = ", ".join(f"{c}/{s}" for c, s in pairs)
            raise SpineError(f"Split '{wanted_split}' was not found in '{repo}' (available: {avail})")
        resolved_config, resolved_split = matched

    records: List[Dict[str, Any]] = []
    cur = offset
    num_rows_total: Optional[int] = None
    while len(records) < limit:
        chunk = min(100, limit - len(records))
        payload = _request_json(
            "GET",
            base,
            "/rows",
            query=[
                ("dataset", repo),
                ("config", resolved_config),
                ("split", resolved_split),
                ("offset", str(cur)),
                ("length", str(chunk)),
            ],
            headers=headers,
            provider="Hugging Face Datasets Server",
            timeout=timeout,
        )
        if num_rows_total is None and isinstance(payload.get("num_rows_total"), int):
            num_rows_total = payload["num_rows_total"]
        rows = payload.get("rows") if isinstance(payload, dict) else None
        if not isinstance(rows, list):
            raise APIError("Hugging Face returned an unexpected response from GET /rows")
        if not rows:
            break
        for entry in rows:
            if len(records) >= limit:
                break
            row = entry.get("row") if isinstance(entry, dict) else None
            if isinstance(row, dict):
                records.append(row)
            elif row is not None:
                records.append({"value": row})
        cur += len(rows)
        if len(rows) < chunk:
            break

    if not records:
        raise SpineError(f"No rows returned for '{repo}' (config '{resolved_config}', split '{resolved_split}')")

    description: Optional[str] = None
    try:
        info = _request_json(
            "GET",
            base,
            "/info",
            query=[("dataset", repo), ("config", resolved_config)],
            headers=headers,
            provider="Hugging Face Datasets Server",
            timeout=timeout,
        )
        desc = (info.get("dataset_info") or {}).get("description") if isinstance(info, dict) else None
        if isinstance(desc, str) and desc.strip():
            description = desc.strip()[:400]
    except SpineError:
        pass

    columns = sorted({k for r in records for k in r.keys()})
    stem = f"{_sanitize_stem(repo)}_{_sanitize_stem(resolved_split)}"
    data_name = file_name or f"{stem}.jsonl"
    if not _plain_name(data_name):
        raise SpineError(f"Invalid file_name '{data_name}': use a plain file name with no slashes")

    total_note = f", total in split: {num_rows_total}" if num_rows_total is not None else ""
    md_lines = [
        f"# Imported Hugging Face dataset: `{repo}`",
        "",
        f"- **Dataset:** `{repo}`",
        f"- **Config:** `{resolved_config}`",
        f"- **Split:** `{resolved_split}`",
        f"- **Imported rows:** {len(records)} (offset {offset}{total_note})",
    ]
    if description:
        md_lines += ["", "## Description", "", description]
    if columns:
        md_lines += ["", "## Columns", ""] + [f"- `{c}`" for c in columns]

    stats = {
        "source": "huggingface",
        "dataset": repo,
        "config": resolved_config,
        "split": resolved_split,
        "offset": offset,
        "imported": len(records),
        "num_rows_total": num_rows_total,
        "columns": columns,
    }
    result = ImportResult(
        source="huggingface",
        records=records,
        data_filename=data_name,
        summary_filename=_summary_name_for(data_name),
        summary_markdown="\n".join(md_lines) + "\n",
        stats=stats,
    )
    if output is not None:
        result.output_path = _write_local(output, records)
    return result


def _write_local(path: PathLike, records: Sequence[Mapping[str, Any]]) -> str:
    dest = os.fspath(path)
    parent = os.path.dirname(dest)
    if parent:
        os.makedirs(parent, exist_ok=True)
    with open(dest, "w", encoding="utf-8") as handle:
        handle.write(serialize_jsonl(records))
    return dest
