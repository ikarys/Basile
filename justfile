# basile dev workflow. Needs the shared dev Postgres (~/workspace/dev-postgres)
# and the rango CLI (cargo install --git https://github.com/ikarys/rango-orm --tag v0.1.1 rango-orm-cli).

set dotenv-load

db_url := env_var_or_default("DATABASE_URL", "postgres://dev:dev@127.0.0.1:5432/basile")
test_db_url := env_var_or_default("TEST_DATABASE_URL", "postgres://dev:dev@127.0.0.1:5432/basile_test")

# show available recipes
default:
  @just --list

# check that the shared dev Postgres is up
# CI provides its own Postgres service, and a machine without Docker a native one (README)
db-check:
  @[ -n "${CI:-}" ] || ! command -v docker >/dev/null || docker exec devpg pg_isready -q || (echo "devpg is down: run 'just up' in ~/workspace/dev-postgres" && exit 1)

# apply migrations to the dev database
migrate: db-check
  rango migrate -d {{db_url}} -m crates/store/migrations

# run the server and the web UI with hot reload; open http://127.0.0.1:5180 (or $PORT)
# without OIDC_* set, "Sign in" logs in a fixed dev admin (dev-auth feature, never in release)
dev: migrate web-install
  #!/usr/bin/env bash
  set -euo pipefail
  export DATABASE_URL="{{db_url}}"
  # The UI port is $PORT (fennec's servers panel hands a free one), else 5180; the API
  # takes the next port so two checkouts never fight over 5180/8080.
  export UI_PORT="${PORT:-5180}"
  if [ -n "${PORT:-}" ]; then api_port=$(( PORT + 1 )); else api_port=8080; fi
  export BIND_ADDR="${BIND_ADDR:-127.0.0.1:$api_port}"
  export PUBLIC_URL="${PUBLIC_URL:-http://127.0.0.1:$UI_PORT}"
  export TOOLS_FILE="${TOOLS_FILE:-config/tools.example.yaml}"
  # No colon: an empty MCP_FILE in .env means "database servers only".
  export MCP_FILE="${MCP_FILE-config/mcp.example.yaml}"
  export RUST_LOG="${RUST_LOG:-info}"
  # Persisted in .env: a key regenerated per run would make stored MCP API keys unreadable.
  if [ -z "${SECRETS_KEY:-}" ]; then
    export SECRETS_KEY="$(openssl rand -base64 32)"
    echo "SECRETS_KEY=$SECRETS_KEY" >> .env
  fi
  trap 'kill 0' EXIT
  cargo run -p basile-server --features dev-auth &
  (cd web && BACKEND_URL="http://$BIND_ADDR" npm run dev) &
  wait -n

# start local stand-ins for Grafana, Prometheus, Elasticsearch and their MCP servers (dev/compose.yaml)
sim-up:
  docker compose -f dev/compose.yaml up -d

# stop the local stand-ins
sim-down:
  docker compose -f dev/compose.yaml down

# run Basile with Docker only (compose.yaml): Postgres, migrations and the server on http://localhost:8080
compose-up:
  #!/usr/bin/env bash
  set -euo pipefail
  # Persisted in .env, shared with `just dev`: the key seals the stored model key and source headers.
  if [ -z "${SECRETS_KEY:-}" ]; then
    export SECRETS_KEY="$(openssl rand -base64 32)"
    echo "SECRETS_KEY=$SECRETS_KEY" >> .env
  fi
  docker compose up -d --build

# create a local platform admin in the compose run, e.g. `just compose-admin admin` (prompts for the password)
compose-admin name:
  docker compose run --rm basile create-admin {{name}}

# stop the compose run (its database volume is kept)
compose-down:
  docker compose down

# load ~400 log indices with a planted incident into the local Elasticsearch (after sim-up)
sim-seed *args:
  python3 dev/elasticsearch/seed.py {{args}}

# seed a scenario into the local VictoriaMetrics/VictoriaLogs (after sim-up), e.g. `just sim-scenario seed kopia-timeout`;
# `seed --dirt 0-3 --scale N` adds bad labels and unrelated data; `run <scenario>` investigates it on the sim server, `score <case> <scenario>` grades a case
sim-scenario *args:
  python3 -I dev/sim/sim.py {{args}}

# a fake Opsgenie Alert API on 127.0.0.1:18794 with the seeded scenario's alerts (after sim-scenario seed); key: OPSGENIE_SIM_KEY, default sim-key
sim-opsgenie *args:
  OPSGENIE_SIM_KEY="${OPSGENIE_SIM_KEY:-sim-key}" python3 -I dev/sim/opsgenie.py {{args}}

# a second server on 127.0.0.1:8097 with its own database and only the sim MCP servers
sim-basile: db-check
  #!/usr/bin/env bash
  set -euo pipefail
  docker exec devpg psql -U dev -d postgres -Atc "select 1 from pg_database where datname='basile_sim'" | grep -q 1 \
    || docker exec devpg createdb -U dev basile_sim
  rango migrate -d postgres://dev:dev@127.0.0.1:5432/basile_sim -m crates/store/migrations
  export DATABASE_URL=postgres://dev:dev@127.0.0.1:5432/basile_sim BIND_ADDR=127.0.0.1:8097 \
    PUBLIC_URL=http://127.0.0.1:8097 TOOLS_FILE=config/tools.example.yaml MCP_FILE=dev/sim/mcp.yaml \
    OPSGENIE_SIM_KEY="${OPSGENIE_SIM_KEY:-sim-key}"
  unset OIDC_ISSUER_URL OIDC_CLIENT_ID OIDC_CLIENT_SECRET
  cargo run -p basile-server --features dev-auth

# install web dependencies when package-lock.json changed
web-install:
  @cd web && ([ node_modules/.package-lock.json -nt package-lock.json ] || npm ci)

# build the web UI into web/dist (served by the server when WEB_DIR=web/dist)
web-build: web-install
  cd web && npm run build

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
  cargo clippy --workspace --all-targets --features basile-server/dev-auth -- -D warnings
  cd crates/store && rango makemigrations --check
  cd web && npm run typecheck
  just deps-check

# fail when a component crate depends on a workspace crate other than domain, forensics or precinct
deps-check:
  cargo metadata --no-deps --format-version 1 | jq '[.packages[] | select(.name == "basile-investigator" or .name == "basile-discovery" or .name == "basile-analyst" or .name == "basile-superintendent") | .name as $p | .dependencies[].name | select(startswith("basile-") and (IN("basile-domain", "basile-forensics", "basile-precinct") | not)) | "forbidden dependency: \($p) -> \(.)\n"] | if length == 0 then empty else (add | halt_error(1)) end'

# format code
fmt:
  cargo fmt --all

# use the repository's git hooks (gitleaks pre-commit)
hooks:
  git config core.hooksPath .githooks

# scan the git history for secrets (the pre-commit hook scans staged changes)
secrets:
  gitleaks git --no-banner --redact .

# check dependency licences, bans and sources
deny:
  cargo deny check licenses bans sources

# line coverage, written to the convention evidence
coverage: db-check
  rango migrate -d {{test_db_url}} -m crates/store/migrations
  TEST_DATABASE_URL={{test_db_url}} cargo llvm-cov --workspace --summary-only | tee audit/evidence/coverage.txt
