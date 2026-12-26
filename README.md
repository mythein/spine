<img src=".github/assets/banner.webp" width="100%" alt="Cerebellar: an API for building superhuman learners. Three rays of a rising sun, the Cerebellar mark, in black on light blue.">

# Spine

Spine by Cerebellar is an always-on training learner: an AI system that keeps learning your **Projects** and **Experiences** from what you share, takes plain-language updates, and answers live once it does better than your current method. This repository holds the `spine` CLI, full-screen TUI, and stdio MCP server (written in Rust, in `cli/`), and the stdlib-only Python SDK (in `sdk/`).

Guides and examples live in the [Spine cookbook](https://github.com/cerebellar-ai/spine-cookbook).

<img src=".github/assets/interface/spine-showcase.gif" width="100%" alt="Spine 0.14.1 terminal interface: workspace overview, live dual-tone Braille learning curve beating the current approach on Lean 4 multi-step proof planning, sub-millisecond live answers, and token usage.">

## What is in Spine

- **Project -> Experience workflow:** Organize durable shared context in `spine project`, and create always-on learners in `spine experience` (`exp`). Experiences start automatically by default, absorb conversational updates and files, and promote improved versions to live serving seamlessly.
- **Direct inference & outcomes:** Query any live experience with `spine decide` (including stateful `--session-id`, `--reset-session`, and `--feedback`), ask plain-language questions with `spine ask`, and report real-world outcomes with `spine outcome`.
- **Full-screen TUI with a live learning dashboard:** Launch bare `spine` in a terminal for a calm, minimal Projects -> Experiences workspace with a grid of figures (projects, experiences, live, learning, needs input, tokens today), the latest activity, and a rich Unicode Braille live learning dashboard (the learning curve next to your current method, streams, trials, answers, `trials/s`, saved versions, events, and learned takeaways), respecting `NO_COLOR`.
- **Built-in MCP server (`spine mcp`):** Exposes strictly the 12 core `Project -> Experience` tools over stdio so Claude, Codex, and Antigravity can manage projects, send updates, answer clarifying questions, upload local files safely, and call `decide`/`ask_experience`/`report_outcome`.
- **External data & trace imports:** Pull traces from Langfuse or LangSmith (with raw I/O redacted by default) or dataset splits from Hugging Face directly into an experience with `spine experience import`, or export locally with `-o`.

## Install

The command-line tool, on macOS and Linux (Apple silicon, Intel, and ARM):

```sh
curl -fsSL https://raw.githubusercontent.com/cerebellar-ai/spine/main/install.sh | sh
```

The script downloads the `spine` binary for your machine from this repository's [releases](https://github.com/cerebellar-ai/spine/releases), verifies its published SHA-256 checksum, and installs it to `~/.local/bin`. Set `SPINE_INSTALL_DIR` for another directory and `SPINE_VERSION` (for example `0.14.1`) for a specific release.

The Python SDK requires Python 3.9 or newer and has zero dependencies:

```sh
pip install "git+https://github.com/cerebellar-ai/spine.git#subdirectory=sdk"
```

The package is `cerebellar-spine`, imported as `spine`. Up to 0.13.5 it was called `mythein-spine`: if you have that one, remove it first with `pip uninstall mythein-spine`, and write the new name in your requirements files.

Sign in and verify access:

```sh
spine auth login        # paste an API key from https://cerebellar.si/platform/keys
spine auth whoami
```

The first command asks you to accept the [Terms of Use](https://cerebellar.si/terms) and [Privacy Policy](https://cerebellar.si/privacy), once on each machine. Where there is no terminal to answer in, such as CI, pass `--accept-terms` or set `SPINE_ACCEPT_TERMS=2026-12-19`.

```python
import spine

client = spine.Client()          # uses the key stored by `spine auth login`
print(client.whoami().email)
print(client.balance().usd)
```

### From source

The CLI requires Rust 1.88 or newer:

```sh
git clone https://github.com/cerebellar-ai/spine.git
cd spine
cargo install --path cli --locked
pip install ./sdk
```

## Commands

```
spine                                    The full-screen interface (at a terminal)

spine auth login [--add]                 Store an API key on this machine (--add keeps existing keys)
spine auth list                          List the API keys stored on this machine
spine auth switch SELECTOR               Switch the default key to another organization
spine auth logout [--revoke]             Remove the stored key
spine auth status                        Check that a key is available and accepted
spine auth whoami                        Show the user, organization, type, and role of the active key

spine org info                           Show the active organization, your role, and its member count
spine org list                           List your organizations and pending invitations
spine org members                        List teammates
spine org invite EMAIL [--role member|admin]
spine org revoke-invite INVITE_ID        Revoke a pending invitation

spine project list [--include-archived]  List projects in your organization
spine project create NAME --summary TEXT [--context TEXT | --context-file FILE] [--slug SLUG]
spine project info [PROJECT]             Show a project's context and experiences
spine project update PROJECT ...         Update name, summary, context, or status
spine project use [PROJECT | --clear]    Set or clear the default project (.spine-project)

spine experience list [--project P] [--include-archived]
spine experience create [NAME] --brief TEXT [--project P] [--success-criteria TEXT]
                        [--current-method TEXT] [--constraints TEXT]
                        [--file FILE]... [--context-file FILE]... [--no-start]
spine experience status ID [--watch]     Plain-language status, questions, and live state
spine experience update ID MESSAGE [--kind progress|blocker|goal_change|answer|feedback|data]
                        [--file FILE]... [--context-file FILE]... [--no-resume]
spine experience history ID [--limit N]  Ordered update journal
spine experience files ID                List uploaded files
spine experience upload ID FILE... [--kind data|context]
spine experience remove-file ID FILE [--kind data|context]
spine experience import langfuse [ID] [-o FILE] [--tag TAG]... [--min-score K=V]...
spine experience import langsmith [ID] [-o FILE] [--project P] [--min-score K=V]...
spine experience import hf DATASET [ID] [-o FILE] [--config CFG] [--split SPLIT]
spine experience pause ID                Pause background learning
spine experience resume ID [--budget-cap HOURS]
spine experience archive ID              Archive an experience (stops learning and serving)
spine experience unarchive ID            Restore an archived experience
spine experience serve ID                Start live serving for a winning version
spine experience stop-serving ID         Stop live serving
spine experience state ID ...            Update auto-serve, auto-resume, budget cap, or idle sleep
spine experience decide ID --state JSON|@FILE|- [--taken JSON] [--effort fast|standard|deep]
                        [--session-id ID] [--reset-session] [--feedback JSON]
spine experience ask ID QUESTION         Ask a live experience a question in plain language

spine decide ID --state JSON|@FILE|- ... Shorthand for asking a live experience for an answer
spine ask ID QUESTION                    Shorthand for asking a live experience in plain language
spine outcome DECISION_ID [--reward N] [--outcome JSON|@FILE|-]
                                         Report how an answer turned out

spine usage [--days N]                   Daily, 7-day, and all-time token usage (1 to 90 days)

spine billing balance                    Prepaid balance
spine billing prices                     Price of each GPU type per GPU-hour
spine billing usage STARTING_ON ENDING_BEFORE [--csv PATH]
                                         Hourly GPU usage and cost (max 14 days)

spine mcp                                Start the stdio MCP server (12 core tools)
spine update [--check]                   Check for and install updates to spine
spine version                            Show the installed version
```

`spine <command> --help` describes every option. `spine exp` is a shorthand alias for `spine experience`.

### The full-screen interface

Launching bare `spine` at a terminal opens the full-screen interface:

- **Sign in:** The first time, accept the Terms of Use and Privacy Policy. Then choose **Sign in with Cerebellar** (opens the web console to create a key) or **Paste an API key**. Press `Esc` to continue signed out.
- **Overview and empty workspace:** A grid of figures on top shows projects, experiences, how many are live, learning or waiting for your input, and the tokens used today, with the latest activity below it. Narrow windows keep the figures that matter most. When empty, a crisp Cerebellar header shows quick-start hints.
- **Projects -> Experiences workspace & live watch:** Browse projects and experiences side by side, inspect inline progress and learned takeaways, press `w` or `Enter` to open the live Braille learning dashboard (learning curve, `trials/s`, saved versions, events, and learned takeaways), or press `u` to send an update/answer, `t` to try a live answer, `p` to pause/resume, `r` to refresh, or `/` to open the command palette.
- **Command palette & home view:** Type `/` to filter slash commands (`/workspace`, `/projects`, `/experiences`, `/watch <id>`, `/import-langfuse`, `/import-langsmith`, `/import-hf`, `/balance`, `/prices`, `/usage`, `/whoami`, `/update`, `/help`, `/quit`), or enter any `spine` command directly without a slash.

Keys in the workspace: `Tab` switch pane, `↑/↓` select, `w` or `Enter` watch live, `g` token usage, `u` update/answer, `t` try a live answer, `p` pause/resume, `r` refresh, `/` commands, `Ctrl+Q` quit. Piped or scripted, bare `spine` exits with a usage error (code 2).

### Projects and Experiences

```sh
spine project create "Logistics" --summary "Fleet routing and inventory planning"
spine project use logistics

spine experience create "Delivery routing" \
    --brief "Assign each order to a vehicle with less delay" \
    --current-method "The nearest free vehicle takes the order" \
    --file orders.csv --context-file dispatch-rules.md

spine experience status EXPERIENCE_ID --watch
spine experience update EXPERIENCE_ID "Cutoff time is 18:00 UTC" --kind answer
```

You can also import traces or datasets directly from Langfuse, LangSmith, or Hugging Face:

```sh
spine experience import langfuse EXPERIENCE_ID --tag routing --min-score success=0.8
spine experience import langsmith EXPERIENCE_ID --project support-router --only-scored
spine experience import hf DATASET EXPERIENCE_ID --split train --limit 1000
```

Provider credentials (`LANGFUSE_PUBLIC_KEY`, `LANGFUSE_SECRET_KEY`, `LANGSMITH_API_KEY`, `HF_TOKEN`) stay on your machine and are never sent to Spine. Trace imports redact raw prompt/output text by default (pass `--include-io` to keep raw text) and upload a normalized JSONL data file alongside a Markdown schema summary as `context`. Pass `-o FILE` without an `EXPERIENCE_ID` to export locally without signing in.

Files are uploaded straight from your machine to storage through a signed link; your Spine API key is never sent to storage.

### Live answers and outcomes

```sh
spine decide EXPERIENCE_ID --state '{"stock": 4, "day": 2}' --effort fast
spine outcome DECISION_ID --reward 1.5
spine ask EXPERIENCE_ID "Stock is at 4 on day 2. How much should I order?"
```

Pass `--state` as inline JSON, `@FILE`, or `-` for standard input. For stateful multi-step experiences, pass `--session-id` (and `--reset-session` when a new run starts) plus optional `--feedback`.

### MCP server

Sign in once with `spine auth login`, then register `spine mcp` with any stdio MCP host (Claude Desktop/Code, Codex, Antigravity):

```json
{
  "command": "spine",
  "args": ["mcp"]
}
```

It exposes 12 core tools: `list_projects`, `create_project`, `get_project`, `update_project`, `list_experiences`, `create_experience`, `get_experience_status`, `update_experience`, `set_experience_state`, `decide`, `ask_experience`, and `report_outcome`.

### Output and exit codes

- `-f json` (or `--json`) prints JSON instead of tables.
- Results go to stdout; prompts, progress, and errors go to stderr.
- Exit code `0` is success, `1` failure, `2` wrong usage, `130` interrupted prompt.

## Configuration

| Variable | Default | Meaning |
| --- | --- | --- |
| `SPINE_API_KEY` | none | API key to use. Takes precedence over the stored key. |
| `SPINE_BASE_URL` | `https://api.cerebellar.si` | Base URL of the API. |
| `SPINE_CONSOLE_URL` | `https://cerebellar.si` | Base URL of the web console. |
| `SPINE_CREDENTIALS_FILE` | `~/.spine/credentials.json` | Where stored keys live. |
| `SPINE_ACCEPT_TERMS` | unset | Set to `2026-12-19` to accept the Terms of Use and Privacy Policy where nobody can answer the prompt. |
| `SPINE_NO_AUTO_UPDATE` | unset | Set to `1` to turn off automatic background updates. |
| `NO_COLOR` | unset | Render monochrome output in the CLI and TUI. |

An empty variable counts as unset. Plain `http://` is refused unless pointing at localhost.

## Python SDK

```python
import spine

client = spine.Client()

project = client.projects.create("Logistics", summary="Fleet routing and inventory")
exp = project.create_experience(
    name="Delivery routing",
    brief="Assign each order to a vehicle with less delay",
    files=["orders.csv"],
    context_files=["dispatch-rules.md"],
)

status = exp.status()
print(status.stage, status.summary)
exp.update("Cutoff time is 18:00 UTC", kind="answer")

# Import traces or datasets directly into an experience
client.import_langfuse(exp.experience_id, tags=["routing"], only_scored=True)
client.import_langsmith(exp.experience_id, project="support-router")
client.import_huggingface(exp.experience_id, "org/dataset", split="train", limit=500)

# Ask a live experience for an answer and report how it turned out
answer = exp.decide({"stock": 4, "day": 2}, session_id="store-1")
client.report_outcome(answer["decision_id"], reward=1.5)
answer = exp.ask("Stock is at 4 on day 2. How much should I order?")
```

`spine.Client(api_key=..., base_url=...)` overrides either setting. A rejected key raises `spine.AuthenticationError`; other request failures raise `spine.APIError` with `.status` and `.detail`; both subclass `spine.SpineError`.

## Development

```sh
scripts/check.sh          # format check, lints, and all tests (needs cargo and uv)
```

Layout:

```
cli/                  the `spine` binary (CLI, TUI, MCP server)
sdk/                  the stdlib-only Python package `cerebellar-spine`
docs/api.md           HTTP contract used by `spine`
tests/fixtures/       shared credentials fixture for CLI and SDK tests
```
