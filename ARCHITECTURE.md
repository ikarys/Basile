# Architecture

## Principles

- Keep it simple.
- Security first.
- Domain logic has no IO.
- Authorization uses a single policy.
- Audit events are written in the same transaction as the action.
- Infrastructure is read-only.
- Vendor-neutral: standard OIDC and an OpenAI-compatible gateway; vendor-specific settings are configuration.

## Crates

| Crate | Role | Workspace crates it depends on |
|---|---|---|
| `crates/domain` | Roles, group-to-role mapping, `policy::can` (platform and team scopes), and the toolset rules (tool categories, layered toggles, read-only mode) | none |
| `crates/store` | Postgres persistence, sessions, audit, AI usage ledger, and job queue; the only crate that runs SQL | none |
| `crates/forensics` | Pure functions over tool output: secret redaction, character caps and compaction | none |
| `crates/connectors` | Outbound LLM and MCP clients | none |
| `crates/server` | Axum HTTP server, OIDC login, sessions, CSRF, JSON API, the detective agent loop, and serving the built web UI | `crates/store`, `crates/connectors`, `crates/domain`, `crates/forensics` |
| `web/` | React 19 + Vite + TypeScript + Tailwind SPA | the API |

## Request flow

`browser -> Axum -> session extractor -> policy::can -> handler -> store/connectors`

`server` runs no SQL and has no sqlx dependency; raw SQL stays in `store` ([ADR 0003](docs/adr/0003-raw-sql-beside-rango.md)).

Audit events are written in the same transaction as the action: login, logout, and each AI call with its usage record.

## Sessions and roles

Sessions are server-side in Postgres. The cookie holds a random token. Only its SHA-256 hash is stored. Roles are frozen at login until expiry or logout. See [ADR 0004](docs/adr/0004-server-side-sessions-and-dev-auth.md).

## Accounts, teams and tools

Access and toolset rules live in `domain`, with no IO: the handlers only load data and call them. A user is a member of teams with a role per team; platform admins are the exception. Local accounts and their login throttle are stored in Postgres ([ADR 0005](docs/adr/0005-local-accounts.md)). The tools a team may use are the platform ceiling narrowed by the team layer, then by read-only mode.

## The detective

`crates/server/src/detective/` runs the agent that answers a case question from the MCP sources. `mod` snapshots the toolset when the case opens and never recomputes it during a run. `prompt` builds the system prompt. `run` is the loop: call the model, execute the tools it asks for, redact then cap each result with `forensics`, store it as evidence, and check that the conclusion cites only evidence of the case. `worker` runs the job workers (`AGENT_WORKERS` per process) with a heartbeat lease. `api` serves the HTTP routes and the SSE step stream.

Steps are append-only and the source of truth: the stream, the case page and resume all read them. A resumed run replays its steps and does not re-call a tool whose result is already stored; a trailing conclusion counts as terminal.

## Configuration

Deployment and resource config (MCP servers, external tools, OIDC, gateway) lives in GitOps files, Helm values, and Kubernetes Secrets. Platform-internal settings will live in the app: database, admin UI, audited.

## Deployment

The `Dockerfile` builds a distroless nonroot image that ships the `rango` CLI and the migrations. The Helm chart in `deploy/helm/alert-sleuth` uses an existing Secret only, a hardened pod, a NetworkPolicy, and a pre-install/pre-upgrade migration Job. See [Migrations run by a Job](docs/adr/0001-migrations-run-by-a-job.md).

## Decisions

- [Migrations run by a Job](docs/adr/0001-migrations-run-by-a-job.md)
- [Licence](docs/adr/0002-licence.md)
- [Raw SQL beside rango-orm](docs/adr/0003-raw-sql-beside-rango.md)
- [Server-side sessions and dev-auth](docs/adr/0004-server-side-sessions-and-dev-auth.md)
- [Local accounts](docs/adr/0005-local-accounts.md)

## Design document

`docs/platform-design.md`

Validated by ikarys on <date>.
