# Spine API: what the command-line tool calls

This document lists every HTTP request the `spine` command-line tool makes.

- **Part 1** summarises the account and billing routes. Their contract is
  fixed elsewhere; it is repeated here only as far as the tool depends on it.
- **Part 2** is a **proposal**: the checkpoint, session and storage routes
  that the training engine has yet to implement. The tool is written against
  this proposal and tested against a mock server that follows it
  (`cli/tests/support/mock.rs`). Nothing in Part 2 is served anywhere yet.
  If the engine needs a different shape, change this document and the tool
  together.

## Conventions (both parts)

- One base URL for everything. The tool reads it from `SPINE_BASE_URL`
  (default `https://api.mythein.com`) and appends the paths below.
- The API key travels in the `X-API-Key` request header. The tool sends it to
  the base URL only, does not follow redirects on API requests, and refuses a
  base URL that is plain HTTP unless the host is the local machine.
- Request and response bodies are JSON (`Content-Type: application/json`).
- Errors have a status code outside 2xx and the body `{"detail": "..."}`. The
  tool shows `detail` to the user. (A list of `{"loc": [...], "msg": "..."}`
  objects in `detail` is also understood.)
- Status codes the tool gives a specific message for: `400`, `401` (key missing
  or rejected), `402` (billing), `403`, `404`, `422` (invalid input), `429`,
  `5xx`.
- Timestamps are RFC 3339 in UTC, for example `2026-12-10T13:00:00Z`.
- Identifiers in paths are percent-encoded by the tool.

## Part 1: account and billing (fixed contract)

| Request | Used by | Fields the tool reads |
| --- | --- | --- |
| `GET /v1/auth/apikey/me` | `auth login` (with the pasted key) | `key_id`, `name`, `note`, `details.org_details.{id,name}`, `details.user_details.{id,email}` |
| `DELETE /v1/auth/apikey/me` → `204` | `auth logout --revoke` | none |
| `GET /v1/auth/whoami` | `auth whoami`, `auth status` | `email`, `user_id`, `org_id`, `org_name` |
| `GET /v1/billing/balance` | `billing balance` | `currency`, `balance_micros`, `balance_usd` |
| `GET /v1/billing/prices` | `billing prices` | `prices[].{gpu_type, usd_per_gpu_hour, active}` |
| `GET /v1/billing/usage?starting_on=&ending_before=` | `billing usage` | `rows[]`; for the table `hour`, `usage_type`, `gpu_type`, `base_model`, `session_id`, `user_email`, `gpu_hours`, `usd_per_gpu_hour`, `cost_usd`; for the total `gpu_milliseconds`, `cost_micros` |

`billing usage` sends both timestamps as `YYYY-MM-DDTHH:00:00Z` and checks
before sending that they are on UTC hour boundaries, in order, and at most 14
days apart. With `-f json` the tool prints the response unchanged; with
`--csv` it writes every field of every row.

The tool does not call `GET /v1/billing/ledger` or
`GET /v1/billing/usage/events` yet.

### Tasks

| Request | Used by | Fields the tool reads |
| --- | --- | --- |
| `GET /v1/worlds` | `task worlds` | `worlds[].{id, name, description}` |
| `GET /v1/tasks` | `task list` | `tasks[].{id, name, file_count, total_bytes, created_via, updated_at}` |
| `POST /v1/tasks` → `201` | `task create` | `id`, `name` |
| `GET /v1/tasks/{id}` | `task info`, `download`, `remove-file`, `delete`, and `create` at its end | the text fields, `created_via`, `created_by`, `created_at`, `updated_at`, `file_count`, `files[].{id, kind, name, size_bytes, status, created_via}` |
| `PATCH /v1/tasks/{id}` | `task update` | as above |
| `DELETE /v1/tasks/{id}` → `204` | `task delete` | none |
| `POST /v1/tasks/{id}/files` → `201` | `task upload`, `task create` | `file.id`, `upload.url`, `upload.headers` |
| `POST /v1/tasks/{id}/files/{file}/complete` | after each upload | the file |
| `GET /v1/tasks/{id}/files/{file}/download` | `task download` | `url` |
| `DELETE /v1/tasks/{id}/files/{file}` → `204` | `task remove-file`, and after a failed upload | none |

Give either `--prompt` or `--goal` when creating a task. The API keeps the
original prompt in `goal`. Use `--world-id` (also `--world`) to select a listed world for a task,
or pass it to `run start` for one run. Selection may be required by the service.
Without a selected world, custom tasks are available only when the service
allows them. The SDK exposes `Client.worlds()`, `create_task(prompt=..., world_id=...)`,
`update_task(..., world_id=...)` and `start_run(..., world_id=...)`.

An upload is three steps: reserve the file (`name`, `kind`, `size_bytes`,
`content_type`), `PUT` its bytes to `upload.url` with exactly `upload.headers`,
then `complete`. The tool sends no API key to `upload.url` or to a download
`url`, accepts only HTTPS for them (HTTP on this machine, for tests), and
releases a reservation whose upload failed. A name from the server is written
to disk only if it is a plain file name; a downloaded file must be the size
the server recorded.

`created_via` is `console` or `api_key`; the tool shows `api_key` as "CLI".
A task of another organization is a `404`, like one that does not exist.

### Training runs

| Request | Used by | Fields the tool reads |
| --- | --- | --- |
| `GET /v1/runs[?task_id=]` | `run list` | `training_open`, `runs[].{id, task_name, status, stage, progress, created_via, created_at}` |
| `POST /v1/runs` → `201` | `run start` | the run. Body `{task_id, max_gpu_hours, profile?}`, the hours as a decimal string (`profile` omitted for `balanced`) |
| `GET /v1/runs/{id}` | `run info`, `run watch` | `status`, `stage`, `progress`, `message`, `max_gpu_hours`, `cancel_requested`, `result`, `metrics`, `stages`, `created_via`, `created_by`, the times |
| `POST /v1/runs/{id}/cancel` | `run cancel` | `status`, `cancel_requested` |

`status` is `queued`, `running`, `succeeded`, `failed` or `cancelled`; `stage`
is `queued`, `preparing`, `planning`, `building`, `checking`, `training`,
`evaluating`, `packaging` or `done`; `progress` is 0 to 100 and never goes
back. `result`, once a run has ended, may carry `verdict` (`better`,
`not_better`, `inconclusive`), `policy_score`, `baseline_score`, `difference`,
`margin`, `scenarios`, `gpu_hours`, `cpu_hours`, `reason` and `questions`.
`POST /v1/runs` answers `403` while training is not open, `404` for a task that
is not the caller's, and `409` when the task has no data file or three runs are
already queued or running. A run of another organization is a `404`.

`metrics`, when present on `GET /v1/runs/{id}`, carries live training progress
and history for the watch dashboard and SDK; every field is optional and
nullable:

- Progress & resource counters: `iteration`, `total_iterations`, `round`,
  `total_rounds`, `episodes`, `steps`, `wall_seconds`, `episodes_per_sec`,
  `eta_seconds`, `gpu_hours_used`, `cpu_hours_used`.
- `best`: `{round, step, score, difference}` for the best evaluation so far.
- `history[]`: `{step, round, elapsed_seconds, policy_score, baseline_score,
  selection_score, difference, margin, episodes, episodes_per_sec}` points over
  training.
- `checkpoints[]`: `{name, round, step, score, difference, best, at}` saved
  checkpoints (`name` is a plain identifier).
- `events[]`: `{at, elapsed_seconds, kind, message}` milestone log entries
  (`kind` is `stage`, `eval`, `checkpoint` or `status`).

Only these public numeric, boolean and safe text fields are surfaced by the CLI
and SDK.

### Models

| Request | Used by | Fields the tool reads |
| --- | --- | --- |
| `GET /v1/models` | `model list` | `serving_open`, `models[].{id, name, evaluation.verdict, training.seconds, serving.status, created_at}` |
| `GET /v1/models/{id}` | `model info` | `name`, `task_name`, `run_id`, `size_bytes`, `training`, `evaluation`, `input_schema`, `output_schema`, `serving`, `created_at` |
| `PATCH /v1/models/{id}` | `model rename` | the model. Body `{name}` |
| `POST /v1/models/{id}/serve` | `model serve` | `serving.status`. Optional body `{latency_tier}` (`standard` sends no body) |
| `POST /v1/models/{id}/stop` | `model stop` | `serving.status` |
| `POST /v1/models/{id}/decide` | `model decide` | `action`, `confidence`, `alternatives[].{action, probability}`, `value`, `agrees_with_taken`, `latency_ms?`. Body `{state, taken?, effort?}` |
| `DELETE /v1/models/{id}` → `204` | `model delete` | nothing |
| `POST /v1/chat/completions` | `model ask` | `choices[0].message.content`, `decision`. Body `{model, messages}` in the OpenAI shape, `model` a model id |

A finished run carries `model_id` once its model is stored. `training` holds
`seconds`, `practice_episodes`, `steps` and `gpu_hours`; `evaluation` holds
`verdict`, `policy_score`, `baseline_score`, `difference`, `margin` and
`scenarios`; `serving.status` is `off`, `starting`, `on` or `stopping`, with
`since`, `decisions`, `last_decision_at` and `chat` (whether the served model
also answers questions in words). `model list --served` and `model use` read
`GET /v1/models` and `GET /v1/models/{id}`. `serve` answers `403` while
serving is not open and `409` for a model that did not beat the current
method; `decide` answers `409` for a model that is not served and `422` for a
state that is not in the model's form, or for any field besides `state` and
`taken`; `delete` answers `409` while the model is served. A model of another
organization is a `404`.

## Part 2: training engine (proposal, not implemented)

The routes below share three path prefixes, which must reach the engine
behind the common base URL: `/v1/checkpoints`, `/v1/training_runs` and
`/v1/sessions`. They use the same `X-API-Key` authentication and error format
as Part 1. A resource the caller may not see answers `404`, not `403`, so that
its existence is not revealed.

### Checkpoint paths

A checkpoint is named by a path:

```
spine://<run_id>/<kind>/<name>
```

| `<kind>` | `checkpoint_type` | Holds |
| --- | --- | --- |
| `weights` | `training` | Training checkpoint |
| `sampler_weights` | `sampler` | Serving checkpoint |

`<run_id>` and `<name>` are not empty, are not `.` or `..`, and contain no
`/`, `\`, whitespace or control characters. The tool rejects any other path
before making a request. A checkpoint's ID within its run is `<kind>/<name>`.

### The checkpoint object

```json
{
  "checkpoint_id": "weights/0001",
  "checkpoint_type": "training",
  "spine_path": "spine://run-a/weights/0001",
  "training_run_id": "run-a",
  "created_at": "2026-12-01T10:00:00Z",
  "size_bytes": 52428800,
  "public": false,
  "expires_at": null,
  "base_model": "example/base-model"
}
```

| Field | Type | Notes |
| --- | --- | --- |
| `checkpoint_id` | string | `<kind>/<name>`. Required. |
| `checkpoint_type` | `"training"` or `"sampler"` | Required. |
| `spine_path` | string | Required. The tool passes it back as given. |
| `created_at` | timestamp | Required. `checkpoint delete --before/--after` compares against it. |
| `training_run_id` | string or absent | |
| `size_bytes` | integer or `null` | |
| `public` | boolean | Absent means `false`. |
| `expires_at` | timestamp or `null` | `null` means the checkpoint is kept until deleted. |
| `base_model` | string or `null` | |

Only documented public fields are shown by the CLI and SDK.

### Routes

In the table, `{cp}` stands for
`/v1/training_runs/{run_id}/checkpoints/{kind}/{name}`.

| Request | Success | Used by |
| --- | --- | --- |
| `GET /v1/checkpoints?limit=&offset=` | `200` list with cursor | `checkpoint list` |
| `GET /v1/training_runs/{run_id}/checkpoints` | `200` list | `checkpoint list --run-id`, `checkpoint delete --run-id` |
| `GET {cp}` | `200` checkpoint object | `checkpoint info` |
| `DELETE {cp}` | `204` | `checkpoint delete` |
| `POST {cp}/publish` | `204` | `checkpoint publish` |
| `DELETE {cp}/publish` | `204` | `checkpoint unpublish` |
| `PUT {cp}/ttl` | `204` | `checkpoint set-ttl` |
| `GET {cp}/files` | `200` file list or job state | `checkpoint download` |
| `GET /v1/checkpoints/storage` | `200` storage rows | `billing checkpoint-storage` |
| `GET /v1/sessions/{session_id}/trace_export` | `200` job state | `session export-trace` |

#### `GET /v1/checkpoints`

The caller's checkpoints across all training runs, newest first.

- `limit`: 1 to 1000, default 100. `offset`: 0 or more, default 0. Other
  values answer `422`.
- Response:

```json
{
  "checkpoints": [ /* checkpoint objects */ ],
  "cursor": {"offset": 0, "limit": 100, "total_count": 2345}
}
```

The tool asks for pages of at most 1000 until it has what the user asked for
(`--limit`, default 20; `0` means all) and reports how many more exist from
`cursor.total_count`. Without a `cursor` it treats the answer as complete.

#### `GET /v1/training_runs/{run_id}/checkpoints`

All checkpoints of one run, oldest first, not paged:
`{"checkpoints": [ ... ]}`. An unknown run answers `404`.

#### `DELETE {cp}`

Deletes the checkpoint permanently. The tool sends up to 8 of these at a
time, reports each failure with its `detail`, and exits with an error if any
failed.

#### `POST {cp}/publish` and `DELETE {cp}/publish`

Make the checkpoint usable by anyone who has its path, or private again. Both
are idempotent and have no body.

#### `PUT {cp}/ttl`

Body: `{"ttl_seconds": 86400}` sets `expires_at` to that many seconds from
now; `{"ttl_seconds": null}` removes the expiry. Proposed limits: 3600 (one
hour) to 315360000 (ten years); other values answer `422`. The tool only
checks that the number is at least 1 and leaves the limits to the server.

#### `GET {cp}/files`

The checkpoint's files as download links. Preparing them may take a while, so
the answer is a job state, always with status `200`:

```json
{"status": "pending"}
```

```json
{
  "status": "ready",
  "files": [
    {"path": "config.json", "size_bytes": 15, "url": "https://..."},
    {"path": "weights/part-0000.bin", "size_bytes": 4096, "url": "https://..."}
  ],
  "expires_at": "2026-12-10T14:00:00Z"
}
```

```json
{"status": "failed", "error": "why it could not be prepared"}
```

- The first request starts the preparation; repeating it returns the state of
  the same job. A request after `ready` returns fresh links.
- `files[].path` is relative, uses `/`, and has no `..`. The tool refuses any
  other path and downloads nothing.
- `files[].url` must work with a plain `GET` and **no API key**: the tool
  never sends `X-API-Key` to it. It must be HTTPS. It may redirect.
- `expires_at` is when the links stop working. The tool asks again when fewer
  than five minutes remain before starting the next file.
- Which files a checkpoint consists of, and in which format, is the engine's
  decision. Before external download is enabled, exported manifests must be
  redacted to public metadata only and internal training state files must be
  excluded.

The tool polls every 2 seconds and gives up after 15 minutes.

#### `GET /v1/checkpoints/storage`

How much storage the organization's checkpoints take now, one row per owner:

```json
{
  "as_of": "2026-12-10T12:00:00Z",
  "rows": [
    {
      "user_id": "0b000000-0000-4000-8000-00000000000b",
      "user_email": "ada@example.com",
      "checkpoint_count": 4,
      "size_bytes": 131073536
    }
  ]
}
```

`as_of` is optional and says how fresh the numbers are. The response carries
no cost: whether checkpoint storage is billed is not decided.

#### `GET /v1/sessions/{session_id}/trace_export`

Builds a trace of the session's requests, for viewing its timeline. Same job
pattern as the file list, always with status `200`:

```json
{"status": "pending"}
{"status": "ready", "url": "https://...", "expires_at": "2026-12-10T14:00:00Z"}
{"status": "failed", "error": "why the trace could not be built"}
```

`url` follows the same rules as `files[].url`. An unknown session answers
`404`. The tool saves the file as `<session_id>.trace` unless told otherwise;
the trace file format is the engine's decision.

### Open points in this proposal

- Whose checkpoints `GET /v1/checkpoints` lists: the calling user's or the
  whole organization's.
- The trace file format, and with it the default file extension.
- The TTL limits.
- Whether checkpoint storage is billed, and if so how it appears in
  `billing usage`.
- Uploading a checkpoint to an external model hub is not specified. It can be
  done by the tool (download, then upload with the user's hub credentials) or
  by the engine; that choice is open.
