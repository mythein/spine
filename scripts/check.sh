#!/bin/sh
# Run every check: formatting, lints and tests of the command-line tool, then
# the SDK's tests against the freshly built binary.
set -eu
cd "$(dirname "$0")/.."

cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build
(cd sdk && SPINE_REQUIRE_CLI=1 uv run pytest)
