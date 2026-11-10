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
| `crates/domain` | Roles, group-to-role mapping, and `policy::can` | none |
| `crates/store` | Postgres persistence, sessions, audit, AI usage ledger, and job queue | none |
| `crates/connectors` | Outbound LLM and MCP clients | none |
| `crates/server` | Axum HTTP server, OIDC login, sessions, CSRF, JSON API, and serving the built web UI | `crates/store`, `crates/connectors`, `crates/domain` |
| `web/` | React 19 + Vite + TypeScript + Tailwind SPA | the API |

## Request flow

`browser -> Axum -> session extractor -> policy::can -> handler -> store/connectors`

Audit events are written in the same transaction as the action.

## Configuration

Deployment and resource config (MCP servers, external tools, OIDC, gateway) lives in GitOps files, Helm values, and Kubernetes Secrets. Platform-internal settings will live in the app: database, admin UI, audited.

## Deployment

The `Dockerfile` builds a distroless nonroot image that ships the `rango` CLI and the migrations. The Helm chart in `deploy/helm/alert-sleuth` uses an existing Secret only, a hardened pod, a NetworkPolicy, and a pre-install/pre-upgrade migration Job. See [Migrations run by a Job](docs/adr/0001-migrations-run-by-a-job.md).

## Decisions

- [Migrations run by a Job](docs/adr/0001-migrations-run-by-a-job.md)
- [Licence](docs/adr/0002-licence.md)

## Design document

`docs/platform-design.md`

Validated by ikarys on <date>.
