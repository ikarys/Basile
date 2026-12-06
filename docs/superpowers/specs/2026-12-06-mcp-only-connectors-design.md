# MCP-only connectors: catalogue, custom headers, lazy catalog

Status: approved in conversation on 2026-12-06. Sub-project 2a; per-user OAuth is 2b.

## 1. Problem

A source is either an MCP server or a declared REST API (`rest.rs`, about 1 100 lines, plus
the Opsgenie, ArgoCD and Azure YAML catalogue). Every REST API is described and maintained by
hand. The only authentication is `Authorization: Bearer <token>`, so a server that wants
`PRIVATE-TOKEN` or `X-Grafana-API-Key` cannot be added. Every enabled tool costs one prompt line
on every model call: Grafana alone exposes 65 tools, and GitLab, Azure and Confluence will add
more.

## 2. Decisions

- MCP is the only connector type. The REST mode, its column and its catalogue are removed; no
  REST source exists in production, so the migration drops them without carrying data over.
- The operator hosts the MCP servers. Basile asks for a URL and, when the server needs it, the
  header values; it never shows tool definitions or other internals.
- Read-only access comes from the tool policy, which already starts with every write and
  destructive tool off.
- Every stored secret is encrypted at rest; there is no plaintext fallback.

## 3. Design

### 3.1 Source and headers

- `mcp_server.api_key` is replaced by `headers`: the JSON list of `{name, value}` pairs, sealed
  as one blob with the existing `SecretBox` (AES-256-GCM, key from `SECRETS_KEY`, the row id as
  associated data). Without `SECRETS_KEY`, saving a source with headers is refused, as saving a
  token is today.
- The migration seals each existing token as `Authorization: Bearer <token>`. It runs in the
  server at startup, not in SQL, because only the server holds the key.
- The connector passes the headers to rmcp's `custom_headers`; `auth_header` is no longer used.
- The API returns header names, never values. Editing a source keeps a value the admin leaves
  empty.
- Header names must be valid HTTP tokens and are refused when they are `Host`,
  `Content-Length`, `Content-Type`, `Accept`, `Connection`, `Transfer-Encoding`, `Cookie`,
  `Mcp-Session-Id` or `Mcp-Protocol-Version`. Values must be visible ASCII without CR or LF.
  This guards against HTTP header injection and request smuggling.

### 3.2 Catalogue

An entry is a YAML declaration in `crates/connectors/catalogue/`: id, name, description,
category, default URL (often empty), and the headers to ask for, each with a label and a
placeholder prefix (for example `Bearer `). An entry whose server holds its own credentials
asks for none.

Entries: Grafana, VictoriaLogs, VictoriaMetrics, Kubernetes, Logchef, ArgoCD, Azure, Opsgenie,
GitLab, Confluence. Each entry's header is taken from that server's documentation when the
entry is written; the source of the fact goes in a YAML comment.

Enabling an entry creates an ordinary source; the form shows only the URL and the header
fields. A custom source shows the same form with free header names.

### 3.3 Lazy catalog per source

- A source with at most 20 enabled tools keeps one prompt line per tool, as today.
- Above 20, the prompt keeps one line for the source: its name, description and tool count.
  `mcp_tools` takes an optional `source` argument and returns that source's tool lines; with
  `tool`, it returns the full schema as today.
- The threshold is a constant, not a setting.
- The full analysis (`limier_fetch`) does not read the prompt catalog and is unchanged.

## 4. Out of scope

Per-user OAuth (2b): connect button, encrypted per-user tokens and refresh, unavailable in
alert runs, warning that evidence is shared with the team.

## 5. Verification

- Backend tests:
  - an existing token becomes a sealed `Authorization: Bearer` header after the startup
    migration;
  - sealed headers do not open on another row;
  - reserved names, CR or LF in values, and invalid names are refused;
  - no header value appears in an API response, a log line or a `Debug` output;
  - saving headers without `SECRETS_KEY` is refused;
  - every catalogue entry parses and has a valid id;
  - a source above 20 tools is folded into one line and `mcp_tools(source)` lists its tools.
- Real run, before and after: prompt tokens and model calls on one chat turn with Grafana
  enabled.
- `SECURITY.md`: the header-injection and encryption-at-rest claims point to their tests.
