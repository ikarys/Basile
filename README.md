<p align="center"><img src="web/public/basile.png" alt="Basile logo" width="200"></p>

# Basile

[![Vibecoding Convention](https://img.shields.io/endpoint?url=https://raw.githubusercontent.com/ikarys/Basile/main/audit/status.json)](VIBECODING.md)

**An AI investigator for SRE and ops teams.**

Basile works an incident like a detective. It gathers evidence across your systems (alerts, metrics, logs, Kubernetes, cloud resources) and connects what belongs together, even when each tool names things differently. It challenges its own hypotheses and names the most probable root cause, then proposes how to fix it. Every conclusion in its report points to the evidence behind it.

Over time it learns your environment: it spots recurring failures and systemic weaknesses. It also suggests improvements, such as labels, tags or alert-rule fixes, that make the next incident faster to solve.

Basile only reads. Its infrastructure credentials are read-only, and every change it suggests is applied by a human.

Status: under active development; see [docs/STATUS.md](docs/STATUS.md).

## Try it

Docker is all you need: [`compose.yaml`](compose.yaml) builds Basile from this checkout and runs it with its own Postgres on http://localhost:8080. Run `just compose-up`, then `just compose-admin admin` (it asks for a password), and `just compose-down` to stop; without `just`, the commands are at the top of that file. On first sign-in Basile asks for the model to use (any OpenAI-compatible endpoint).

## Tools

| Tool | Status | What it saves time on |
|---|---|---|
| Incidents | Available | Troubleshooting: report with cited evidence, remediation, prevention, confidence level |
| Alert hygiene | Available | Finding which alerts are useful, noisy, mistuned, or should be turned off |
| Jira RUN tickets | Planned | Sorting tickets and pre-analysing the important ones, posted as a Jira comment |
| Knowledge assistant | Planned | Answers from Confluence runbooks and TAD, with links to the source |

Tools developed in other repositories can be listed in the portal as external tools.

## Investigate

A platform admin creates a team in one form, with its people, local accounts and sources. A message in a case starts an agent that calls the team's sources as often as the question needs, reads the results, and answers with cited evidence, asking for a missing fact when only a human knows it.

## Connect Alertmanager

A team admin creates the team's webhook token on the **Alerts** page; the token is shown once. Add a receiver to Alertmanager:

```yaml
receivers:
  - name: basile
    webhook_configs:
      - url: https://basile.example.com/api/alerts
        send_resolved: true
        http_config:
          authorization:
            type: Bearer
            credentials: <token>
```

Each Alertmanager group opens one case, investigated by the alert analyst when an LLM is configured. A new alert in a group whose case is still open adds a turn to that case, or is only recorded while a turn is running. When the analysis ends with leads still open and none supported, the investigator takes a follow-up turn on the same case to confirm or refute them, once per alert batch; its answer is in the conversation and does not change the leads. Every alert, firing or resolved, is kept in the team's alert history. The analyst also reads how often each rule fired over the last 30 days and which rules usually fire with it (last 90 days), and can suggest a rule change (threshold, duration, grouping, labels, removal) on the Proposals page for a team admin to decide.

A platform admin can schedule discovery in the platform settings (`discovery_interval_hours`, off by default): Basile then maps every source again once no discovery has started within that many hours, on behalf of the admin who set the interval.

Every hour the Superintendent reviews the learned map: an alias used at least 20 times without a failure is proposed for confirmation, one that failed 3 times in a row for rejection. A platform admin decides on the Proposals page, and Basile applies an approved review itself. When `superintendent_interval_hours` is set (off by default), the Superintendent model also reads the last 7 days of run figures per component (outcomes, exhausted budgets, tool errors, cache hits) and may propose up to three setting changes, each with its figures; an approved change is applied and audited like a manual one.

An investigation is one loop: the model calls the read tools of the enabled MCP servers, several at a time, reads what they return, and goes on until it can answer with evidence. What it cannot guess about a source (index and label names, tenants, conventions) goes in **Instructions per source** on the **Map** page: the agent reads the confirmed ones at the start of every question.

The **Limier recipes** page holds hand-written queries for VictoriaMetrics and VictoriaLogs, from an earlier way of investigating. No run uses them today.

## Platform principles

- Runs as a container on Kubernetes, SSO login required, every action audited.
- Read-only on infrastructure, enforced by credentials. The only write is an opt-in, audited Jira comment.
- Models are reached through any OpenAI-compatible gateway (LiteLLM, vLLM, OpenAI), switchable by configuration; sources are MCP servers, called directly.

## Development

```sh
just sim-up # optional: local Grafana (:3300), Prometheus (:9090), Elasticsearch (:9200), VictoriaMetrics (:18428), VictoriaLogs (:19428) and their MCP servers
just sim-seed # optional: ~400 Elasticsearch log indices with a planted incident
just sim-scenario seed kopia-timeout # optional: a scenario in VictoriaMetrics/VictoriaLogs; `run` and `score` grade an investigation
just dev    # API on 127.0.0.1:8080 and the UI on http://127.0.0.1:5180 (dev login); PORT=n moves both to n and n+1
just test
just lint
just sim-down
```

### Without Docker

Basile needs PostgreSQL (CI tests on 17), not Docker. Install it natively, create a role and two databases, and point `just` at them; `just dev` and `just test` then run as above (the `sim-*` recipes still need Docker):

```sh
sudo apt install postgresql        # or: brew install postgresql@17 && brew services start postgresql@17
sudo -u postgres psql -c "create role dev login createdb password 'dev'"
createdb -h 127.0.0.1 -U dev basile
createdb -h 127.0.0.1 -U dev basile_test
export DATABASE_URL=postgres://dev:dev@127.0.0.1:5432/basile
export TEST_DATABASE_URL=postgres://dev:dev@127.0.0.1:5432/basile_test
```

The database check is skipped when the `docker` command is absent; migrations still fail with a clear error if the database is unreachable. The two URLs can also go in `.env`.

`just` reads a local `.env` (copy `.env.example`). Configuration:

- `LLM_BASE_URL`, `LLM_MODEL`, `LLM_API_KEY`: any OpenAI-compatible gateway (LiteLLM, vLLM, OpenAI). Optional: a platform admin can set the model (URL, model, API key) in the app instead, and every replica follows within 30 seconds. When `LLM_BASE_URL` is set the environment wins and the app cannot change it. AI features are off until one of the two is set; `LLM_MAX_TOKENS`, `LLM_TIMEOUT_SECS` and `LLM_PLAN_REASONING_EFFORT` apply to both.
- `MCP_FILE`: the sources the AI may query (`config/mcp.example.yaml`), each an MCP server. Each entry can be turned on or off, restricted to an allowlist of tools, and given a token through an environment variable. Platform admins can also add, edit, test and delete MCP servers from the **Sources** page, from the catalogue or with custom headers; those are stored in the database and picked up within 30 seconds by every replica. A server that signs in with OAuth (for example behind agentgateway) is added with OAuth on and connected with **Connect for everyone**: every run then uses that connection. Anyone may also connect their own account from the chat's Connectors panel, and the runs they ask for use their rights; alert and scheduled runs always use the shared connection. Basile registers itself at the server's authorization server (dynamic client registration) with `{PUBLIC_URL}/api/mcp-oauth/callback` as its redirect URI.
- `SECRETS_KEY`: 32 random bytes in base64 (`openssl rand -base64 32`), from a Secret. It encrypts the header values (tokens, API keys) and OAuth tokens of servers added in the app and the API key of a model set in the app; without it, saving either is refused. `just dev` generates one into `.env` on first run.
- `TOOLS_FILE`: external tools shown in the portal (`config/tools.example.yaml`), each one can be turned on or off.

Server:

| Variable | Default | Meaning |
|---|---|---|
| `DATABASE_URL` | required | PostgreSQL connection URL. |
| `PUBLIC_URL` | required | URL users reach Basile at; an `https://` URL makes the session cookie secure. |
| `BIND_ADDR` | `0.0.0.0:8080` | HTTP listen address. |
| `SESSION_TTL_HOURS` | `8` | Session lifetime. |

Sign-in and access:

| Variable | Default | Meaning |
|---|---|---|
| `OIDC_ISSUER_URL` | unset | SSO issuer; without it, `just dev` signs in a fixed dev admin. |
| `OIDC_CLIENT_ID` | required with OIDC | Client registered at the IdP. |
| `OIDC_CLIENT_SECRET` | unset | Client secret, from a Secret; leave unset for a public client. |
| `OIDC_SCOPES` | `openid email profile` | Space-separated scopes. |
| `OIDC_GROUPS_CLAIM` | `groups` | ID token claim holding the user's groups. |
| `AUTH_SOURCES` | `oidc` | Comma list of `oidc`, `local`. At least one; the local routes are absent unless `local` is listed. |
| `PLATFORM_ADMIN_GROUPS` | empty | Comma list of IdP groups whose members become platform admins. |
| `CLIENT_IP_HEADER` | unset | Header carrying the client address, for the login throttle. Set it only behind a proxy that overwrites it; see [SECURITY.md](SECURITY.md). |
| `READ_ONLY_MODE` | `false` | `true` turns off every write and destructive MCP tool, whatever the toggles say. |

Agent:

| Variable | Default | Meaning |
|---|---|---|
| `AGENT_WORKERS` | `2` | Detective workers in this process. `0` serves HTTP only. See `crates/server/src/config.rs`. |

Observability:

| Variable | Default | Meaning |
|---|---|---|
| `RUST_LOG` | `info` | Log filter; logs are JSON lines on stdout. |
| `METRICS_ADDR` | unset | Address of a separate listener serving Prometheus `/metrics` (e.g. `0.0.0.0:9090`); no metrics when unset. It has no authentication: keep it off the ingress (the Helm chart's `metrics` block does). |

Local accounts have no email step: an admin creates the account and gets a one-time set-password link to hand over. The first platform admin is created from the command line, which prompts for the password twice:

```sh
kubectl exec -it deploy/basile -- basile create-admin alice
```

Administrators see live connection health, a model test and AI usage per person and tool on the Connections page.
In production the server also serves the built UI when `WEB_DIR` points at `web/dist` (`just web-build`).

## Deployment

A container image (`Dockerfile`) and a Helm chart (`deploy/helm/basile`); `compose.yaml` runs it on one machine without Kubernetes. The chart takes an existing Secret for credentials and runs the database migrations in a pre-install/pre-upgrade Job; see `deploy/helm/basile/values.yaml`.

## How it is built and verified

Most of the code is written with AI assistance (Claude Code and a local model), reviewed by the maintainer: see [VIBECODING.md](VIBECODING.md) for the process and the checks anyone can re-run, [SECURITY.md](SECURITY.md) for the threat model and the test behind each security claim, [ARCHITECTURE.md](ARCHITECTURE.md) and [audit/](audit/README.md) for the reviews. Contributing: [CONTRIBUTING.md](CONTRIBUTING.md).

Licensed under MIT or Apache-2.0, at your option.
