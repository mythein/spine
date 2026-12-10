# Spine

Spine is Mythein's API for training and serving models. This repository holds
its command-line tool, `spine` (written in Rust, in `cli/`), and its Python SDK
(in `sdk/`).

Guides and examples live in the
[Spine cookbook](https://github.com/mythein/spine-cookbook).

## Status

This is an early version. Read this before relying on anything here.

- The **account and billing** commands (`spine auth`, `spine billing balance`,
  `prices`, `usage`) and the SDK's `Client` work against the live API at
  `api.mythein.com`.
- The **checkpoint, session and checkpoint-storage** commands are written
  against a proposed contract, [`docs/api.md`](docs/api.md), which the
  training engine has yet to implement. Until the server offers those routes
  they fail with "Not found" and say why.
- **Training runs are not open yet.** The Python SDK has no training or
  sampling clients.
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
spine auth login                 Store an API key on this machine
spine auth logout [--revoke]     Remove the stored key
spine auth status                Check that a key is available and accepted
spine auth whoami                Show the user and organization of the active key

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

`spine.Client(api_key=..., base_url=...)` overrides either. A rejected key
raises `spine.AuthenticationError`; any other failure of a request raises
`spine.APIError`, with `.status` and `.detail`; both are `spine.SpineError`.

## Not there yet

- Server side of the checkpoint, session and checkpoint-storage commands (see
  [`docs/api.md`](docs/api.md), Part 2).
- `spine billing` commands for the ledger of credits and debits and for raw
  usage events.
- Uploading a checkpoint to an external model hub.
- Training and sampling clients in the SDK.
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
