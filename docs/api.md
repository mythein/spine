# Spine API: what the command-line tool calls

This document lists the HTTP requests made by `spine` `0.10.0` and the `cerebellar-spine` Python SDK.

## Conventions

- Base URL comes from `SPINE_BASE_URL` (default `https://api.cerebellar.si`). Plain `http://` is refused unless the host is localhost.
- The API key travels in `X-API-Key` to the base URL only; redirects are not followed on API requests, and signed storage links never receive the API key.
- Request and response bodies are JSON (`Content-Type: application/json`).
- Error bodies use `{"detail": "..."}` (or a list of `{"loc": [...], "msg": "..."}`).
- Timestamps are RFC 3339 in UTC. Path identifiers are percent-encoded.

## Account and billing

| Request | Used by | Key fields |
| --- | --- | --- |
| `GET /v1/auth/apikey/me` | `auth login` | `key_id`, `name`, `note`, `details.org_details.{id,name}`, `details.user_details.{id,email}` |
| `DELETE /v1/auth/apikey/me` -> `204` | `auth logout --revoke` | none |
| `GET /v1/auth/whoami` | `auth whoami`, `auth status` | `email`, `user_id`, `org_id`, `org_name` |
| `GET /v1/billing/balance` | `billing balance` | `currency`, `balance_micros`, `balance_usd` |
| `GET /v1/billing/prices` | `billing prices` | `prices[].{gpu_type, usd_per_gpu_hour, active}` |
| `GET /v1/billing/usage?starting_on=&ending_before=` | `billing usage` | `rows[]` (UTC hour boundaries, max 14 days apart) |

## Projects

| Request | Used by | Key fields |
| --- | --- | --- |
| `GET /v1/projects[?include_archived=true]` | `project list`, MCP `list_projects` | `projects[]` |
| `POST /v1/projects` -> `201` | `project create`, MCP `create_project` | `name`, `summary`, optional `context`, `slug` |
| `GET /v1/projects/{ref}[?include_archived=true]` | `project info`, MCP `get_project` | project summary, `context`, `experiences[]` |
| `PATCH /v1/projects/{ref}` | `project update`, MCP `update_project` | optional `name`, `summary`, `context`, `status` (`active` or `archived`) |

## Experiences

| Request | Used by | Key fields |
| --- | --- | --- |
| `GET /v1/experiences[?project_id=&include_archived=true]` | `experience list`, MCP `list_experiences` | `experiences[]` |
| `POST /v1/experiences` -> `201` | `experience create`, MCP `create_experience` | `project_id`, `brief`, optional `name`, `success_criteria`, `current_method`, `constraints`, `auto_serve`, `auto_resume_on_update`, `budget_cap_gpu_hours`, `default_run_gpu_hours`, `idle_sleep_hours`, `start` |
| `GET /v1/experiences/{id}/status` | `experience status`, MCP `get_experience_status` | `experience_id`, `name`, `stage`, `progress_percent`, `summary`, `improvement`, `serving`, `interface`, `questions[]`, `budget`, `recent_activity[]` |
| `GET /v1/experiences/{id}/updates[?limit=]` | `experience history` | `updates[].{update_id, seq, kind, message, file_ids, created_at}` |
| `POST /v1/experiences/{id}/updates` -> `201` | `experience update`, MCP `update_experience` | `message`, `kind`, optional `file_ids`, `resume` |
| `POST /v1/experiences/{id}/state` | `pause`, `resume`, `archive`, `unarchive`, `serve`, `stop-serving`, `state`, MCP `set_experience_state` | optional `action`, `auto_serve`, `auto_resume_on_update`, `budget_cap_gpu_hours`, `default_run_gpu_hours`, `idle_sleep_hours` |
| `GET /v1/experiences/{id}/files` | `experience files` | `files[].{file_id, kind, name, size_bytes, content_type, status, created_at, uploaded_at}` |
| `POST /v1/experiences/{id}/files` -> `201` | `experience upload`, `experience import`, MCP | `name`, `kind` (`data` or `context`), `size_bytes`, `content_type` -> returns `{file, upload: {url, headers}}` |
| `POST /v1/experiences/{id}/files/{file_id}/complete` | after `PUT` to `upload.url` | completed `file` record |
| `DELETE /v1/experiences/{id}/files/{file_id}` -> `204` | `experience remove-file`, failed upload cleanup | none |

## Live answers, questions, and outcomes

| Request | Used by | Key fields |
| --- | --- | --- |
| `POST /v1/experiences/{id}/decide` | `decide`, `experience decide`, MCP `decide` | `state`, optional `taken`, `effort`, `session_id`, `reset_session`, `feedback` -> `decision_id`, `action`, `confidence`, `alternatives`, `value`, `latency_ms` |
| `POST /v1/experiences/{id}/ask` | `ask`, `experience ask`, MCP `ask_experience` | `question` -> `answer`, optional `decision` |
| `POST /v1/outcomes` | `outcome`, MCP `report_outcome` | `decision_id`, optional `reward`, `outcome` |
