# MCP OAuth: connect a source, per source and per user

Status: draft, 2026-12-07. Sub-project 2b of the MCP-only connectors (2026-12-06).

## 1. Problem

A source authenticates only with fixed headers. MCP servers behind a gateway such as
agentgateway answer `401` with `WWW-Authenticate: Bearer` and publish OAuth metadata (RFC 9728
protected-resource metadata, then authorization-server metadata with dynamic client
registration and PKCE S256). Their tokens are delegated user tokens that expire within the
hour, so a pasted header stops working the same day. MCP clients such as Claude solve this
with a "Connect" button: register, authorize in the browser, store the refresh token, refresh
silently.

## 2. Decisions

- A source authenticates with headers or with OAuth, not both.
- Two token owners:
  - the **source token**, connected once by a platform admin, used by every run;
  - a **user token**, connected by a person for themself, used by the runs they ask for.
- A run asked for by a person (chat turn, full analysis, manual discovery) uses that person's
  token when they have one, else the source token. A background run (alert, handover,
  scheduled discovery) uses the source token only. With no usable token the source is left out
  of the run's toolset, with the reason shown.
- Read-only stays a credential property: a delegated token carries the person's rights, so the
  tool policy and `READ_ONLY_MODE` still apply, and the connect dialog asks the admin to
  connect the source with a read-only account.
- Evidence fetched with a user token is stored in the case, which the whole team reads; the
  connect dialog says so.
- rmcp's `auth` feature does the protocol (discovery, registration, PKCE, exchange, refresh);
  Basile supplies Postgres-backed state and credential stores. No second OAuth library.

## 3. Design

### 3.1 Source and catalogue

- `mcp_server.auth`: `headers` (default) or `oauth`. An OAuth source stores no headers.
- `mcp_server.oauth_client`: the registered client (`client_id`, optional secret, issuer,
  scopes), sealed with `SecretBox` bound to the source id. Registration happens on the first
  connect and is kept until the URL changes; a URL change clears it and every token of the
  source.
- A catalogue entry may declare `auth: oauth`. For a custom source, the Test button that meets
  a `401` with OAuth metadata offers to switch the source to OAuth.
- The redirect URI is fixed: `{PUBLIC_URL}/api/mcp-oauth/callback`.

### 3.2 Connect flow

1. `POST /api/mcp-servers/{id}/oauth/start` with `{owner: "source" | "me", return_to}`.
   `source` needs `ManagePlatform`; `me` needs `RunTool` on a team that may use the source.
2. The server resolves metadata through rmcp, registers a client when none is stored, and
   builds the PKCE authorization URL with the advertised scopes plus `offline_access`. rmcp's
   default resolver refuses every private address, and internal gateways resolve to one (the
   agentgateway host answers `10.188.x`), so Basile uses `new_allowing_private_addresses`:
   private ranges are allowed, as for the source URL an admin already enters; loopback,
   link-local (cloud instance metadata), multicast and reserved addresses stay refused.
3. The state goes to `mcp_oauth_state` (csrf hash, source id, owner, initiating user, sealed
   PKCE verifier, `return_to`, created at), so the callback may land on any replica. A state
   lives 10 minutes and is used once.
4. `GET /api/mcp-oauth/callback?code&state` requires the session of the initiating user,
   exchanges the code, stores the credentials and redirects to `return_to`, which must be a
   path on Basile (no scheme, no host).
5. Audited as `mcp_oauth.connected` / `mcp_oauth.disconnected` with source, owner and outcome,
   never a token.

### 3.3 Tokens

- `mcp_oauth_token(source_id, user_id NULL for the source token, credentials, connected_by,
  connected_at, needs_reconnect)`. `credentials` is rmcp's `StoredCredentials` as JSON, sealed
  and bound to `source_id/user_id`. Deleting the source or the user deletes its tokens.
- A Postgres `CredentialStore` per (source, owner). Its refresh guard is an advisory lock on
  that pair, so two replicas never spend the same rotating refresh token.
- A rejected refresh marks the token `needs_reconnect`; the source card and the chat panel
  show "Reconnect", and runs fall back as in section 2.
- Tokens are never returned by the API, logged, audited or put in a prompt.

### 3.4 Runs and sessions

- `run.requested_by` (nullable user) records who asked for the turn; alert, handover and
  scheduled runs leave it empty.
- `McpServer` keeps one MCP session per owner instead of one per source. An OAuth session uses
  rmcp's `AuthClient` over the owner's credential store, which refreshes on expiry and retries
  once on `401`.
- Toolset snapshots and tool calls pass the owner chosen by the rule in section 2.

### 3.5 Web

- Source card: auth chip ("Connected by Alice", "Not connected", "Reconnect"), and
  **Connect for everyone** / **Disconnect** for platform admins.
- Chat side panel, Connectors: an OAuth source shows **Connect my account** or "Using the
  shared connection", and **Disconnect** for one's own token.

## 4. Out of scope

- Service accounts without a browser (client credentials, `private_key_jwt`), although the
  gateway supports them; a later `auth: oauth-client` mode.
- Client ID metadata documents (SEP-991) and pre-registered clients.
- Per-team source tokens.
- Rotation of `SECRETS_KEY`.

## 5. Verification

- Backend tests, against a fake authorization server and MCP server in the test process:
  - discovery, registration and an S256 PKCE exchange end to end;
  - a state is single-use, expires, and is refused for another user's session;
  - a callback on another `AppState` (second replica) completes from the database state;
  - `return_to` with a scheme or host is refused (open redirect);
  - concurrent refreshes with a rotating refresh token spend it once;
  - a rejected refresh sets `needs_reconnect`;
  - a user's run prefers the user token; an alert run never uses one; no token leaves the
    source out of the toolset;
  - credentials are sealed, do not open on another row, are never in an API response, a log
    line or an audit row, and are sent only to the source URL;
  - deleting the source or the user removes its tokens; a URL change clears them.
- Real check: connect the agentgateway Grafana route, run a chat turn, wait past expiry, run
  an alert case on the source token.
- `SECURITY.md`: threat-model rows for OAuth state CSRF, open redirect, token theft and
  delegated rights; the stale SSRF row rewritten (admins now enter URLs); each claim with its
  test.
- New dependency surface: rmcp `auth` (oauth2, url, async-trait), checked on crates.io in the
  commit.
