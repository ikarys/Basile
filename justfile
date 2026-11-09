# alert-sleuth dev workflow.

# show available recipes
default:
  @just --list

# run the server locally
dev:
  #!/usr/bin/env bash
  set -euo pipefail
  BIND_ADDR="${BIND_ADDR:-127.0.0.1:8080}" RUST_LOG="${RUST_LOG:-info}" cargo run -p alert-sleuth-server

# run tests
test:
  cargo test --workspace

# check formatting and lints
lint:
  cargo fmt --all --check
  cargo clippy --workspace --all-targets -- -D warnings

# format code
fmt:
  cargo fmt --all
