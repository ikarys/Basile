# alert-sleuth dev workflow. Needs the shared dev Postgres (~/workspace/dev-postgres)
# and the rango CLI (cargo install --git https://github.com/ikarys/rango-orm --tag v0.1.1 rango-orm-cli).

db_url := env_var_or_default("DATABASE_URL", "postgres://dev:dev@127.0.0.1:5432/alert_sleuth")
test_db_url := env_var_or_default("TEST_DATABASE_URL", "postgres://dev:dev@127.0.0.1:5432/alert_sleuth_test")

# show available recipes
default:
  @just --list

# check that the shared dev Postgres is up
db-check:
  @docker exec devpg pg_isready -q || (echo "devpg is down: run 'just up' in ~/workspace/dev-postgres" && exit 1)

# apply migrations to the dev database
migrate: db-check
  rango migrate -d {{db_url}} -m crates/store/migrations

# run the server locally; without OIDC_* set, log in at /auth/dev-login (dev-auth feature, never in release)
dev: migrate
  #!/usr/bin/env bash
  set -euo pipefail
  export DATABASE_URL="{{db_url}}"
  export BIND_ADDR="${BIND_ADDR:-127.0.0.1:8080}"
  export PUBLIC_URL="${PUBLIC_URL:-http://$BIND_ADDR}"
  export RUST_LOG="${RUST_LOG:-info}"
  cargo run -p alert-sleuth-server --features dev-auth

# run tests (migrates the test database first)
test: db-check
  rango migrate -d {{test_db_url}} -m crates/store/migrations
  TEST_DATABASE_URL={{test_db_url}} cargo test --workspace

# generate a migration after changing crates/store/src/models.rs
makemigrations:
  cd crates/store && rango makemigrations

# check formatting, lints and that models match the migrations
lint:
  cargo fmt --all --check
  cargo clippy --workspace --all-targets -- -D warnings
  cargo clippy --workspace --all-targets --features alert-sleuth-server/dev-auth -- -D warnings
  cd crates/store && rango makemigrations --check

# format code
fmt:
  cargo fmt --all
