<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/banner-dark.png">
  <img src=".github/assets/banner-light.png" width="100%" alt="Spine: the command-line tool and Python SDK for the Training Spine API. Architectural limestone-grey banner with the Mythein aperture wordmark and a halftone sunburst.">
</picture>

# Spine

Spine is Mythein's API for training and serving models. This repository holds
its command-line tool, `spine` (written in Rust, in `cli/`), and its Python SDK
(in `sdk/`).

Guides and examples live in the
[Spine cookbook](https://github.com/mythein/spine-cookbook).

<img src=".github/assets/interface/spine-showcase.gif" width="100%" alt="The spine full-screen interface in a terminal framed on a pastel art-gray backdrop: signing in with an API key, importing a Hugging Face dataset and scored Langfuse traces into a task, listing tasks and training runs, watching a delivery-routing run in the live Braille training dashboard with score curves, throughput, checkpoints and events, and listing trained models.">

## Status

This is an early version. Read this before relying on anything here.

- The **account and billing** commands (`spine auth`, `spine billing balance`,
  `prices`, `usage`) and the SDK's `Client` work against the live API at
  `api.mythein.com`.
- The **task** commands (`spine task`) are written and tested against the
  API's task routes; they work once the server offers those routes.
- The **checkpoint, session and checkpoint-storage** commands, and the SDK's
  calls for them, are written against a proposed contract,
  [`docs/api.md`](docs/api.md), which the training engine has yet to
  implement. Until the server offers those routes they fail with "Not found"
  (in the SDK, `spine.APIError` with status 404).
- The **run** commands (`spine run`) and the SDK's task and run calls are
  written and tested against the API's run routes. **Training is not open
  yet**: until it is, `spine run start` says so and starts nothing.
- The **model** commands (`spine model`) and the SDK's model calls are
  written and tested against the API's model routes. **Serving is not open
  yet**: until it is, `spine model serve` says so and starts nothing.
- The Python SDK has no low-level training or sampling clients.
- The SDK is not on PyPI; it installs from this repository.

## Install

The command-line tool, on macOS and Linux (Apple silicon, Intel and ARM):

```sh
curl -fsSL https://raw.githubusercontent.com/mythein/spine/main/install.sh | sh
```

The script downloads the `spine` binary for your machine from this
repository's [releases](https://github.com/mythein/spine/releases), checks it
against the published SHA-256 and puts it in `~/.local/bin`. Set
`SPINE_INSTALL_DIR` for another place and `SPINE_VERSION` for a particular
release. Read [`install.sh`](install.sh) first if you prefer; it is short.

The Python SDK needs Python 3.9 or newer and has no dependencies:

```sh
pip install "git+https://github.com/mythein/spine.git#subdirectory=sdk"
```

Then sign in and make a first request:

```sh
spine auth login        # paste an API key from https://mythein.com/platform/keys
spine auth whoami
```

```python
import spine

client = spine.Client()          # uses the key `spine auth login` stored
print(client.whoami().email)
print(client.balance().usd)
```

### From source

The command-line tool needs a Rust toolchain. It is developed and tested with
Rust 1.100; the declared minimum, 1.88, is the highest minimum among its
dependencies and has not been tested itself.

```sh
git clone https://github.com/mythein/spine.git
cd spine
cargo install --path cli --locked   # puts `spine` into ~/.cargo/bin
pip install ./sdk
```

## Commands

```
spine                            The full-screen interface (at a terminal)

spine auth login                 Store an API key on this machine
spine auth logout [--revoke]     Remove the stored key
spine auth status                Check that a key is available and accepted
spine auth whoami                Show the user and organization of the active key

spine task list                  Tasks of your organization
spine task worlds                List available worlds
spine task create (--prompt TEXT | --goal TEXT) [--world-id ID]
                  [--name --success --current-method --constraints
                  --instructions | --instructions-file FILE]
                  [--data FILE]... [--knowledge FILE]...
spine task info TASK_ID          A task and its files
spine task update TASK_ID ...    Change its text ("" clears a field)
spine task upload TASK_ID FILE... [--kind data|knowledge]
spine task import langfuse [TASK_ID] [-o FILE] [--tag TAG]... [--min-score K=V]...
spine task import langsmith [TASK_ID] [-o FILE] [--project PROJECT] [--min-score K=V]...
spine task import hf DATASET [TASK_ID] [-o FILE] [--config CFG] [--split SPLIT]
spine task download TASK_ID [-o DIR] [--force]
spine task remove-file TASK_ID NAME [--kind data|knowledge]
spine task delete TASK_ID [-y]
spine run list [--task TASK_ID]  Training runs of your organization
spine run start TASK_ID --max-gpu-hours N [--world-id ID] [--profile fast|balanced|thorough] [--watch]
spine run info RUN_ID            Where a run is and, once it has ended, its result
spine run watch RUN_ID           Follow a run with a progress bar until it ends
spine run cancel RUN_ID [-y]

spine model list [--served]      Models your runs trained, or only those served now
spine model info MODEL_ID        How it was trained, how it did, whether it is served
spine model rename MODEL_ID NAME
spine model serve MODEL_ID [--latency-tier standard|low-latency]
                                 Turn serving on (also: enable)
spine model stop MODEL_ID        Turn serving off; the model is kept (also: disable)
spine model use MODEL_ID         How to call the model from your own code
spine model decide MODEL_ID --state JSON|@FILE|- [--taken JSON|@FILE] [--effort fast|standard|deep]
                                 Ask a served model what to do in a state
spine model outcome DECISION_ID [--reward N] [--outcome JSON|@FILE|-]
                                 Report what happened after a decision
spine model ask MODEL_ID QUESTION
                                 Ask a served model a question in words
spine model delete MODEL_ID [-y]

spine billing balance            Prepaid balance
spine billing prices             Price of each GPU type per GPU-hour
spine billing usage STARTING_ON ENDING_BEFORE [--csv PATH]
                                 Hourly GPU usage and cost for a time window
spine billing checkpoint-storage [--csv PATH]            (needs the engine)
                                 Storage taken by checkpoints

spine checkpoint list [--run-id ID] [--limit N]          (needs the engine)
spine checkpoint info PATH
spine checkpoint download PATH [-o DIR] [--force]
spine checkpoint publish PATH
spine checkpoint unpublish PATH
spine checkpoint set-ttl PATH (--ttl SECONDS | --remove)
spine checkpoint delete PATH... [-y]
spine checkpoint delete --run-id ID [--type TYPE] [--before TIME] [--after TIME] [-y]

spine session export-trace SESSION_ID [-o PATH] [--url-only]   (needs the engine)

spine version
```

`spine <command> --help` describes each command. A checkpoint `PATH` looks
like `spine://<run-id>/weights/<name>` or
`spine://<run-id>/sampler_weights/<name>`.

### The full-screen interface

`spine` with no command, at a terminal, opens a full-screen interface.

<table>
  <tr>
    <td width="50%"><img src=".github/assets/interface/sign-in.png" alt="The sign-in screen: the Mythein mark, and two ways in, signing in with Mythein or pasting an API key."></td>
    <td width="50%"><img src=".github/assets/interface/commands.png" alt="The home screen with the command list open after typing a slash: tasks, runs, watch, models, balance and more."></td>
  </tr>
  <tr>
    <td>Sign in with Mythein, or paste a key you have.</td>
    <td>Type <code>/</code> for the commands.</td>
  </tr>
  <tr>
    <td width="50%"><img src=".github/assets/interface/runs.png" alt="Importing Hugging Face data and Langfuse traces into a task, followed by the styled tasks and runs lists with colored status labels and progress bars."></td>
    <td width="50%"><img src=".github/assets/interface/watch-live.png" alt="The live training watch dashboard: dual progress and budget bars, a Braille score curve comparing policy and selection against the baseline with the best marker, throughput strip, checkpoints table and timestamped events."></td>
  </tr>
  <tr>
    <td>External imports, tasks and runs.</td>
    <td><code>/watch</code> and <code>spine run watch</code> live dashboard.</td>
  </tr>
  <tr>
    <td colspan="2"><img src=".github/assets/interface/watch-done.png" alt="A finished delivery-routing run in the watch dashboard showing the complete 64-iteration curve rising from -944.0 to -812.0 (+100.0 vs baseline), checkpoints and final held-out evaluation."></td>
  </tr>
  <tr>
    <td colspan="2">Completed run view with final evaluation, checkpoints and score trajectory.</td>
  </tr>
</table>

- Without a stored key it starts on a sign-in screen. **Sign in with Mythein**
  opens the console page that creates a key for this machine; **Paste an API
  key** is for a key you already have. Either way the key is pasted, shown as
  dots, checked with the server and stored, as `spine auth login` does. Esc
  goes on signed out.
- Signed in, it shows the balance and the organization, a welcome card with
  the main shortcuts, and an input line. Type `/` for the commands: the list
  narrows as you type, ↑/↓ choose, Tab completes and Enter runs. A line
  without a slash runs as a `spine` command, such as `task list` or
  `run info RUN_ID`.
- `/tasks`, `/worlds`, `/runs` and `/models` show styled lists: each run's
  state in colour with a progress bar, each model's result and whether it is
  served. The welcome card counts the tasks, the runs under way and the models
  served.
- `/watch RUN_ID` (and interactive `spine run watch RUN_ID`) opens a
  full-screen live training dashboard with iteration and GPU-hour budget bars,
  a high-resolution Braille score chart (`policy`, `selection`, `baseline` and
  `best`), a throughput (`ep/s`) strip, saved round checkpoints, and live
  events. Press `q` to detach while the run continues, `c` to request
  cancellation, `l` to inspect logs and results, or `?` for keys.
- `/import-langfuse`, `/import-langsmith` and `/import-hf` pull traces or
  dataset splits straight from Langfuse, LangSmith or Hugging Face into a task
  with raw prompt/output redaction by default.
- A command that asks before it deletes or stops something (`task delete`,
  `run cancel`, `model delete`, `checkpoint delete`) shows what it would do,
  and the interface asks: y and Enter go ahead, Enter or Esc keep it.

Keys: Enter runs, Tab completes, ↑/↓ move in the list or through what was
typed, PgUp/PgDn scroll, Ctrl+L clears, Ctrl+C stops what runs (or quits),
Ctrl+Q quits. Piped or scripted, `spine` with no command is a usage error,
as it always was.

### Logging in

```
$ spine auth login
Create an API key: https://mythein.com/platform/keys/new?name=spine-cli-<hostname>

Paste your API key: ********
Logged in as you@example.com (Your Organization). Stored API key '<name>' as the default credential.
```

`login` prints the web console page that creates a key named after this
machine, then asks for the key. The input is hidden; when standard input is
not a terminal, one line is read from it instead. The key is checked with the
server before it is stored. If a key is already stored, `login` refuses: run
`spine auth logout` first.

`logout` removes the key from this machine only. The key stays active on the
server; the command prints where it can be deleted. `logout --revoke` also
revokes the key on the server, for every machine that uses it.

`status` prints whether a credential is available and whether the server
accepts it, and exits with an error if either is not the case.

### Billing

Spine bills GPU time in US dollars against a prepaid balance. `billing usage`
takes a window of at most 14 days whose ends are on UTC hour boundaries:

```sh
spine billing usage 2026-12-01T00:00:00Z 2026-12-08T00:00:00Z
spine billing usage 2026-12-01 2026-12-08 --csv usage.csv     # a date means midnight UTC
spine -f json billing usage 2026-12-01 2026-12-08
```

There is one row per hour, usage type, GPU type, base model, session and
user. The table shows the main columns and a total; CSV and JSON carry every
field the server returns.

### Tasks

Describe the decision and how you will judge it in a single prompt. Files are
optional with a prompt. If your organization requires a world, choose one from
`spine task worlds`. Replace `city` with a listed ID. You can omit `--world-id`
where custom tasks are enabled. A world chosen at run start applies only to that run.

```sh
spine task worlds
spine task create --prompt "Assign deliveries to reduce delays without overtime" --world-id city
spine run start TASK_ID --max-gpu-hours 0.25
```

```python
available = client.worlds()
if any(world["id"] == "city" for world in available):
    task = client.create_task(prompt="Reduce delays without overtime", world_id="city")
```

If a run asks questions, use `spine task update TASK_ID --instructions "..."`
or `client.update_task(task_id, instructions="...")` and start a new run.

A task is what you want a model to learn to decide: a goal, how the result is
judged, what is done today, limits, instructions, and files. Files are either
`data` (records to learn from) or `knowledge` (documents that explain the
work). It is the same task in the web console: what you create or upload here
shows there, and the other way round, for your organization only.

```
spine task create --goal "Assign each order to a vehicle with less delay" \
    --current-method "The nearest free vehicle takes the order" \
    --data orders.csv --knowledge how-we-dispatch.md
spine task list
spine task download TASK_ID -o dispatch
```

Bring the files as you have them. Read when a model is trained: tables as CSV
or TSV (with a comma, semicolon or tab), Excel (`.xlsx`), JSON and JSON Lines;
documents as Markdown, Word (`.docx`) and text. Any other file is kept with the
task and the upload says that its format is not read yet.

You can also import traces, spans, scores and datasets directly from Langfuse,
LangSmith or Hugging Face Datasets:

```sh
spine task import langfuse TASK_ID --tag routing --min-score success=0.8
spine task import langsmith TASK_ID --project support-router --only-scored
spine task import hf DATASET TASK_ID --split train --limit 1000
```

Provider credentials (`LANGFUSE_PUBLIC_KEY`, `LANGFUSE_SECRET_KEY`,
`LANGSMITH_API_KEY`, `HF_TOKEN`) stay on this machine and are never sent to
Spine. Trace imports strip raw prompt and output text by default (keeping
structural summaries, spans, metrics and scores; pass `--include-io` to keep
raw text) and upload a normalized JSONL data file alongside a Markdown schema
summary in `knowledge/`. Pass `-o FILE` without a `TASK_ID` to export locally
without signing in.

Files go straight from this machine to storage through a signed link; the API
key is never sent there. `download` writes a folder with `task.json`, `data/`
and `knowledge/`, and refuses a directory that already has something in it
unless `--force` is given.

### Training runs

A run trains a model for one task, within the GPU-hours you allow. It is the
same run in the web console: start it in one and follow it in the other.

```
spine run start TASK_ID --max-gpu-hours 1 --watch
spine run watch RUN_ID
```

Leave `--profile` out (or pass `balanced`) for the default trade-off between
training speed and thoroughness; use `--profile fast` for quicker iterations or
`--profile thorough` for deeper optimization.

In an interactive terminal, `watch` opens the full-screen live training
dashboard with iteration and budget bars, a Braille score chart against the
baseline, throughput (`ep/s`), saved checkpoints and live events (`q` detaches
while the run continues; `c` requests cancellation; `l` toggles logs/details).
When piped, scripted, or passed `-f json`, `watch` falls back to compact
single-line progress or JSON. When the run ends it prints the result: whether
the model does better than your current method on scenarios it never trained
on, both scores, the difference with its margin, and the GPU-hours used. If
more detail is needed before a model can be trained, the result lists the
questions; add the answers to the task and start a new run. `watch` exits 0
for a run that succeeded (or after detaching) and 1 for one that failed or was
cancelled. `cancel` stops a waiting run at once and a running one at its next
step.

### Models

A run that finishes leaves a model. It is the same model in the web console.

```
spine model info MODEL_ID
spine model serve MODEL_ID
spine model decide MODEL_ID --state '{"stock": 4, "day": 2}'
```

`info` shows how long the model trained and on how much practice, how it did
against your current method on scenarios it never trained on, the form a
state and a decision have for this model, and whether it is served. A model
is served only if it did better than your current method. A served model
answers `decide`: you give a state (as JSON, as `@FILE`, or `-` for standard
input) and get the action it would take, how sure it is, the other actions it
weighed with their shares, the outcome it expects, response latency and a
decision id. A decision never calls a language model. Use `--effort fast` for
the fastest answer, `standard` (the default), or `deep` for higher decision
effort. With `--taken`, what your own system did in that state, it
also says whether the two agree. A state that is not in the model's form is
refused with the reason. `outcome` reports what happened after a decision,
the reward it earned, your own account of it or both, against its decision
id; outcomes are kept with the decision for drift checks and retraining. `stop` ends
serving and keeps the model, so it can be turned on again; `list --served`
shows what is on; `delete` removes a model for good, once it is no longer
served.

`use` prints the requests a served model answers, written out for that
model: the decision route, and a question in words through an
OpenAI-compatible route (`/v1/chat/completions`), which any OpenAI client can
call with your Spine API key and the model's id. `ask` sends one such
question from the terminal; its answer is written from the model's own
decision and takes longer than `decide`.

### Output and exit codes

- `-f json` (or `--format json`) prints JSON instead of tables. For commands
  that read from the server, this is the server's response.
- Results go to standard output; prompts, progress and errors go to standard
  error.
- Exit code `0` is success, `1` any failure, `2` wrong usage, `130` an
  interrupted prompt.

## Configuration

| Variable | Default | Meaning |
| --- | --- | --- |
| `SPINE_API_KEY` | none | API key to use. Takes precedence over the stored key. |
| `SPINE_BASE_URL` | `https://api.mythein.com` | Base URL of the API. |
| `SPINE_CONSOLE_URL` | `https://mythein.com` | Base URL of the web console, for the links `auth login` and `auth logout` print. |
| `SPINE_CREDENTIALS_FILE` | `~/.spine/credentials.json` | Where the stored keys live. |

An empty variable counts as unset.

**Which key is used:** `SPINE_API_KEY` if set, otherwise the default key in
the credentials file. The SDK also accepts a key passed in code, which comes
first.

**The credentials file** is one JSON document holding named keys and which of
them is the default. The command-line tool and the SDK read and write the
same file. Its directory is created with mode `0700` and the file with mode
`0600`; it is replaced atomically on every change. Treat it like a password.

**Transport:** the API key is sent in the `X-API-Key` header, to the base URL
only. A base URL with plain `http://` is refused unless it points at the
local machine. Download links are fetched without the key.

## Python SDK

```python
import spine

client = spine.Client()                  # key and address as the CLI resolves them
me = client.whoami()                     # me.email, me.org_name, me.user_id, me.org_id
client.balance().usd                     # Decimal, exact
client.prices()                          # [Price(gpu_type, micros_per_gpu_hour, active), ...]
client.usage("2026-12-01", "2026-12-08") # rows by the hour; dates mean midnight UTC

spine.has_credentials()      # True if a key is available; no network access
spine.resolve_api_key()      # the key to use, or raises spine.SpineError
spine.resolve_base_url()     # "https://api.mythein.com" unless overridden

store = spine.CredentialStore()          # the same file the CLI writes
key = store.default_key()                # a spine.StoredKey, or None
```

Tasks and runs, the same ones the console and the CLI show:

```python
task = client.create_task("Assign each order to a vehicle with less delay",
                          current_method="The nearest free vehicle takes the order",
                          data=["orders.csv"], knowledge=["how-we-dispatch.md"])
client.tasks(); client.task(task["id"])
client.upload_file(task["id"], "returns.csv")          # kind="data" or "knowledge"
client.import_langfuse(task["id"], tags=["routing"], only_scored=True)
client.import_langsmith(task["id"], project="support-router")
client.import_huggingface("org/dataset", task["id"], split="train", limit=500)
client.download_task(task["id"], "dispatch")           # task.json, data/, knowledge/

if client.training_open():
    run = client.start_run(task["id"], max_gpu_hours=1, profile="balanced")
    done = client.wait_run(run["id"], on_progress=lambda r: print(spine.progress_bar(r)))
    done["status"], done["result"], done.get("metrics") # live curve, checkpoints, events
client.runs(); client.run(run_id); client.cancel_run(run_id)

model = client.model(done["model_id"])                 # training, evaluation, serving
if client.serving_open():
    client.serve_model(model["id"])                    # serving["status"]: "starting", then "on"
    answer = client.decide(model["id"], {"stock": 4, "day": 2}, effort="fast")
    answer["action"], answer["confidence"], answer["policy_top"]
    client.report_outcome(answer["decision_id"], reward=-2.0)  # what happened after it
    words = client.ask(model["id"], "Stock is at 4 on day 2. How much should I order?")
    words["choices"][0]["message"]["content"], words["decision"]
    client.models(served=True)                         # what is served now
    client.stop_model(model["id"])                     # off; the model is kept
client.models(); client.rename_model(model_id, "Dispatch v2"); client.delete_model(model_id)
client.openai_base_url                                 # base_url for an OpenAI client
```

Checkpoints and session traces, once the training engine serves them
([`docs/api.md`](docs/api.md), Part 2):

```python
path = "spine://run-1/sampler_weights/final"
client.checkpoints(limit=20); client.checkpoints("run-1")   # newest first; all of one run
client.checkpoint(path)                                     # size, type, public, expiry
client.download_checkpoint(path)                            # into run-1_sampler_weights_final/
client.publish_checkpoint(path); client.unpublish_checkpoint(path)
client.set_checkpoint_ttl(path, 86400)                      # None keeps it for good
client.delete_checkpoint(path)
client.checkpoint_storage()["rows"]                         # storage by owner
client.export_trace("sess-1")                               # writes sess-1.trace
```

Files go from this machine straight to storage through a signed link; the API
key is never sent there.

`spine.Client(api_key=..., base_url=...)` overrides either. A rejected key
raises `spine.AuthenticationError`; any other failure of a request raises
`spine.APIError`, with `.status` and `.detail`; both are `spine.SpineError`.

## Not there yet

- Server side of the checkpoint, session and checkpoint-storage commands (see
  [`docs/api.md`](docs/api.md), Part 2).
- `spine billing` commands for the ledger of credits and debits and for raw
  usage events.
- Uploading a checkpoint to an external model hub.
- Low-level training and sampling clients in the SDK.
- Downloading a trained model.
- A package on PyPI; binaries for Windows; shell completions; proxy
  settings; automatic retries.
- Windows has not been tested.

## Development

```sh
scripts/check.sh          # format check, lints, all tests (needs cargo and uv)
```

To try the tool by hand without a server, start the mock that the tests use.
It serves made-up data and accepts the one key it prints:

```sh
cargo run --example mock_server -- 127.0.0.1:8787
export SPINE_BASE_URL=http://127.0.0.1:8787
export SPINE_CREDENTIALS_FILE="$(mktemp -d)/credentials.json"
spine auth login
```

Layout:

```
cli/                  the `spine` binary
  src/                commands, credentials store, HTTP client, output
  tests/              end-to-end tests and the mock server
  examples/           the mock server as a program
sdk/                  the Python package `spine`
docs/api.md           the HTTP requests the tool makes
tests/fixtures/       a credentials file both the tool's and the SDK's tests read
```

## Licence

No licence has been chosen for this repository yet.
