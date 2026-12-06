# Plan: shared SRE/Ops tools platform (start from the need)

## Context

SRE/ops spend their time on run work. That means sorting alerts (many noisy or badly tuned) and Jira RUN tickets (some created by alerts), digging into incidents to find the real problem, and doing routine checks.
We are building **one shared platform** that hosts several tools. Each tool must save measurable time on a recurring task. Tools whose code lives elsewhere can also be integrated.
The current repo is ignored: we start from scratch. Out of scope: managing IaC resources (that will be a separate platform).

Requirements given by the user:
- Container deployed on Kubernetes, **mandatory SSO login**, **audit of who did what**, quotas possible later.
- Access to models and MCP through a **LiteLLM gateway, swappable** for another one without rewriting.
- Target tools: (1) incident troubleshooting with report, evidence, remediation, prevention and confidence; (2) ML alert sorting: useful / noisy / mistuned / turn off; (3) ML sorting and analysis of Jira RUN tickets, with a preventive report posted as a Jira comment.

## Stack decisions

| Need | Choice | Why |
|---|---|---|
| Language | **Rust** (Axum, Tokio) | Integration-heavy core. The user's own crates exist. Single binary, small image. |
| LLM | **llm-providers-connector** | Generic OpenAI-compatible client. Base URL, key and model aliases per task come from config, so changing gateway is a config change. |
| MCP | `rmcp` (official Rust SDK), streamable HTTP | A list of MCP servers in config, not LiteLLM-specific. |
| DB | **Postgres + rango-orm**, **pgvector** for similarity | Dev: shared `devpg`, base `basile`. Prod: any managed Postgres. pgvector support in rango-orm to be checked; raw SQL as fallback, stated in an ADR. |
| UI | **React + Vite + Tailwind** SPA in `web/` | Modern UI, chosen by the user. Talks to a JSON API under `/api`. In prod the Axum binary serves the built assets (same origin, so the session cookie and CSRF token work unchanged); in dev Vite proxies `/api` to Axum. |
| ML | Explainable statistics + `linfa` (logistic regression / trees) once labels exist; embeddings through the gateway | Modest needs. A Python worker only if one turns out necessary, plugged in as an external tool over HTTP. |

## Security and operations (cross-cutting, from day 1)

- **SSO**: OIDC authorization code + PKCE implemented in the app (`openidconnect` crate), any standards-compliant IdP (Keycloak, Okta, Entra ID, Google, Authentik, Dex...): no vendor-specific code, the groups claim name and the platform-admin groups are configuration (`OIDC_GROUPS_CLAIM`, `PLATFORM_ADMIN_GROUPS`); group-to-team mappings live in the database. The product is generic, for any company or SRE/ops team. Server-side sessions in Postgres, cookie `HttpOnly; Secure; SameSite=Lax`, CSRF token on POSTs. No route without login, except `/healthz` and `/readyz`.
  - Dev: a `dev-auth` mode with a fixed user, compiled only behind a Cargo feature that is absent from the release image.
- **Authorization**: roles mapped from IdP groups (`viewer`, `operator`, `admin`). A pure `policy::can(user, action, resource)` function, unit-tested, Each handler calls `CurrentUser::require(action)`, which only asks the policy; no other rule exists.
- **Audit**: an append-only `audit_events` table (actor, time, action, target, outcome, details), written in the **same transaction** as the action. The app's DB role has no `UPDATE`/`DELETE` on that table. Each event is also emitted as a JSON log line for the SIEM. An admin page lists and filters events.
- **Quotas (later)**: from day 1, a `usage` ledger (user, tool, tokens, from the `usage` field of LLM responses), and the user's identity sent in the OpenAI `user` field for attribution on the gateway side. Enforcement (a check before a job starts) only once someone actually needs it.
- **Read-only infra by credentials**: each source has its own read-only account. The only write is the Jira comment, done with a separate account that may only comment, dry-run by default, with a preview and an explicit confirmation (audited).
- **Sources**: MCP servers only, from the operator file or added by platform admins (catalogue entry or custom source). Custom header values are sealed with `SECRETS_KEY` and never returned. A source with more than 20 enabled tools takes one prompt line; `mcp_tools` lists its tools on demand.
- **Ops**: structured JSON logs (`tracing`), `/healthz` + `/readyz`. Secrets via K8s Secrets / External Secrets, never in a ConfigMap. Non-root distroless image. A simple Helm chart (Deployment, Service, Ingress, NetworkPolicy, CronJobs).

## Architecture

```
crates/
  domain/       pure types and rules (Alert, Ticket, Evidence, Report, Role, policy), no IO
  store/        Postgres persistence (rango-orm), migrations, audit, usage, jobs
  connectors/   llm (llm-providers-connector), mcp (rmcp), opsgenie, jira: thin clients
  tool-incidents/  tool-alerts/  tool-tickets/   one crate per tool (own deps, isolated tests)
  server/       binary: Axum, OIDC, portal, tool registry, job worker, CLI (`serve`, `worker`, `run <job>`)
```

- **Internal tool contract**: each tool crate exposes `fn tool() -> Tool { id, name, required_role, router, jobs }`. The registry is an explicit list in `server`, with no dynamic plugin system.
- **External tools** (independent code, any language): a `tools.yaml` entry (id, name, url, health_url, required_role). The portal shows the card according to the role, a link and the health status. The external tool authenticates against the same IdP (its own OIDC client).
  - v1 does not do iframe or proxying. A `POST /api/audit` endpoint for external tools will be added when the first one needs it.
- **Jobs**: long-running analyses go through a Postgres queue (`FOR UPDATE SKIP LOCKED`). The worker runs in the same binary (`server worker`) and can be scaled as a separate Deployment if needed.
- **Periodic work** (hygiene scoring, Jira ticket scans): **K8s CronJobs** that call `server run <job>`. No scheduler inside the app.

## Phases (each tool gets its own short spec before coding)

**P0: Foundation** (this plan, in detail)
1. Cargo workspace, Justfile (`just dev` = Postgres check + migrations + server; Vite dev server added with the UI), CI (fmt, clippy, test).
2. Store crate and migrations (rango CLI): users/sessions, audit_event (append-only by trigger), usage_record, job queue. No tool_registry table: `tools.yaml` is config.
3. OIDC + sessions + roles + policy + extractor, `dev-auth` feature.
4. Portal: React SPA (`web/`) with tool cards (internal + `tools.yaml`) and the admin audit page, backed by `/api` JSON endpoints.
5. Connectors: LLM (one `chat_json` call) and MCP (list/call tools, per-server on/off and tool allowlist), with usage recorded. Embeddings and the OpenAI `user` field are deferred to P3/P4: llm-providers-connector does not offer them yet.
6. Dockerfile + Helm chart, `README.md`, `VERIFICATION.md`, `SECURITY.md` (threat model, what is not protected, each claim linked to a test).

**P1: Incidents**: ingest alerts (Opsgenie, read-only API) → group → collect evidence through MCP (metrics, logs, deploys) → LLM report with cited evidence, remediation, prevention, confidence capped when evidence is missing → user feedback (labels).

**P2: Alert hygiene**: per-rule features from the history (auto-closed without ack, flapping, MTTA/MTTR, weekly volume, link to an incident or ticket, time of day) → explainable classification useful / noisy / mistuned / turn off, with the figures → SRE labels → `linfa` model once there are enough labels.

**P3: Jira RUN tickets**: read-only sync → embeddings + similar past tickets (pgvector) → importance score → preventive analysis on important tickets (reuses the P1 pipeline) → preview → Jira comment (audited) → link alerts ↔ tickets.

**P4: Knowledge assistant (Confluence runbooks + TAD)**:
- CronJob sync of an **allowlist of spaces** (runbooks, TAD), read-only account → chunks by section → embeddings (pgvector).
- Exposed two ways: (a) a chat tool that answers with links to the cited page/section; (b) a `knowledge` evidence source reused by P1 (incidents) and P3 (tickets).
- Permissions: only index spaces that every platform user is allowed to read (otherwise a document leak). Anything else stays out of scope.

**Existing projects to reuse**:
- `~/workspace/sre/alerts-ml` (Python, Opsgenie export, features, labeling, rule extraction) is the base for the P2 spec: port its features or plug it in as an external worker.
- `~/workspace/sre/alerthub-onCall` (Rust/Axum 0.8, edition 2024): align conventions with it; a possible future alert source.

## Execution

- Repo: a **new repo** (name to choose). `basile` is archived; its `skills/*.md` prompts serve as reference for P1.
- The Rust code is written by the local LLM (qwen) from precise briefs, falling back to a Sonnet subagent. Claude frames and reviews with `cargo test` / clippy. One commit per P0 step.

## Verification (P0)

- `cargo test`:
  - policy (role × action matrix);
  - audit (the action and its event are committed together; the app role cannot `UPDATE`/`DELETE` `audit_events`);
  - session/CSRF (POST without token → 403; unauthenticated route → redirect to login);
  - registry (unreachable external tool shown, not a crash; card hidden when the role is missing).
- `cargo clippy -D warnings`, `cargo fmt --check` in CI.
- `just dev` → login with `dev-auth` → portal → audit page shows the login.
- LLM connector test against the local endpoint (`127.0.0.1:8000/v1`); changing gateway = changing `LLM_BASE_URL` only.
- `helm template` + `kubectl apply --dry-run=server` on a test cluster. Real SSO tested against a local Keycloak (any OIDC IdP works the same way).
