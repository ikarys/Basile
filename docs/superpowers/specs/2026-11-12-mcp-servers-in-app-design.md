# In-app MCP servers with API key and OAuth

Status: slice 1 (database servers and API keys, sections 3, 4 and 7 admin part) implemented; OAuth and per-user credentials (sections 5 and 6) not started.

## 1. Purpose

MCP servers are only declared in `MCP_FILE` (GitOps), loaded once at startup, with an optional
bearer token read from an environment variable. Testing against a real estate (the NAS homelab:
VictoriaLogs, VictoriaMetrics, Grafana, Logchef, Kubernetes) shows the gap: adding a source means
editing a file, adding a Secret and restarting, and servers protected by OAuth (the standard MCP
authorization flow, as Notion's remote MCP server uses) cannot be used at all.

Success: a platform admin adds an MCP server from the UI, picks no auth, an API key or OAuth,
and the server is usable by the next model turn without a restart. For an OAuth server, clicking
"Connect" opens the provider's sign-in page in a popup and the connection is live when it closes.
A server can use one shared connection for the whole platform, or one connection per user.

## 2. Scope

In:

- Servers stored in the database beside the file-declared ones (section 3).
- Encrypted credential storage: API keys and OAuth tokens (section 4).
- The MCP OAuth flow: discovery, dynamic client registration, PKCE, refresh (section 5).
- Shared and per-user credentials, and what the detective does with them (section 6).
- Admin UI to add, edit, test and remove servers; a "My connections" page (section 7).

Out, with the reason:

- Servers added by team admins (team-scoped) or by any user (personal). Team scope adds a new
  scope to the policy and to tool selection; personal servers let any user make the platform send
  requests to an arbitrary URL (SSRF). The data model does not prevent adding team scope later.
- Per-user API keys. Asking every user to paste a key is not a flow anyone wants; an API key is a
  shared credential.
- OAuth for file-declared servers. GitOps stays the place for static, token-in-Secret servers.
- Delegating authorization to a gateway (LiteLLM, mcp-remote). It would make per-user
  credentials impossible and add a required external component.
- Key rotation tooling. Each ciphertext carries a key version byte so rotation can be added
  without a data migration.

## 3. Servers

Two sources feed one registry:

- **File servers** (`MCP_FILE`): unchanged behaviour, shown read-only in the UI as "managed by
  file".
- **Database servers**: table `mcp_server`.

| Column | Notes |
|---|---|
| `id` | Same rules as the file (`[a-z0-9-]`), unique across both sources: a clash is refused. |
| `name`, `url` | `url` is a streamable HTTP endpoint, `http` or `https`. |
| `enabled` | Disabled servers are kept and hidden from the agent. |
| `allowed_tools` | Optional allowlist, same meaning as in the file. |
| `fan_out` | Optional `{argument, values}`: Limier repeats each call of a tool whose input schema has `argument` once per value (1 to 8), e.g. VictoriaLogs tenants. Same meaning as in the file. |
| `auth_kind` | `none`, `api_key` or `oauth`. |
| `credential_mode` | `shared` or `per_user`. `api_key` requires `shared`. |
| `api_key_header` | For `api_key`: header name, default `Authorization` with a `Bearer ` prefix; any other name sends the raw key. |
| `oauth_scopes` | Optional, space-separated. |
| `oauth_client_id` | Optional pre-registered client for servers without dynamic client registration. Its secret, if any, is stored encrypted in `mcp_credential`. |
| `created_by`, `created_at`, `updated_at` | |

The registry becomes shared state reloaded after every change to `mcp_server`, so the next tool
listing and model turn see the change. The pod that made the change reloads at once; every pod
also reloads every 30 seconds, so other replicas catch up within that delay. A stale listing is
safe because every call re-reads the server row and refuses a deleted or disabled server.

Tool toggles (read-only / write / destructive categories, one-by-one switches) and
`READ_ONLY_MODE` apply to database servers exactly as to file servers.

Only platform admins (`Action::ManagePlatform`, through `policy::can`) create, edit, delete and
test servers, and connect shared credentials.

## 4. Credentials and encryption

Table `mcp_credential`: `server_id`, `user_id` (NULL for a shared credential), `kind`
(`api_key`, `oauth`, `oauth_client_secret`), `ciphertext`, `expires_at` (OAuth access token),
`status` (`active`, `expired`), `connected_by`, `connected_at`. One row per (server, user, kind).

- Cipher: AES-256-GCM, random 96-bit nonce per value, the server id, user id and kind as
  associated data so a ciphertext cannot be moved to another row. Format:
  `version byte || nonce || ciphertext+tag`.
- Key: `SECRETS_KEY` (32 bytes, base64), from a Kubernetes Secret, never a ConfigMap or file.
  Without it, the server starts, `auth_kind = none` servers work, and adding or using an
  authenticated database server returns a clear error naming the missing variable.
- The OAuth payload holds the access token, refresh token, expiry, issuer and the client
  registration obtained by dynamic registration.
- No secret leaves the server: API responses carry only `configured`, `connected_by`,
  `connected_at`, `expires_at` and `status`. Secrets are never logged; types holding them redact
  `Debug` as the file loader already does.
- Deleting a server deletes its credentials. A user can delete their own per-user credential; an
  admin can delete the shared one.

New dependency: `aes-gcm` (RustCrypto). Checked on crates.io at implementation time (exact name,
maintainer, current version), noted in the commit.

## 5. OAuth flow

Built on `rmcp`'s `auth` feature (`AuthorizationManager`), which implements the MCP authorization
spec: protected resource metadata (RFC 9728), authorization server metadata (RFC 8414), dynamic
client registration (RFC 7591), PKCE. The platform implements `rmcp`'s `CredentialStore` and
`StateStore` on Postgres with the encryption of section 4. Writing the flow by hand on `oauth2`
was rejected: about 600 lines to keep in step with every revision of the MCP spec.

1. The user clicks "Connect" (admin for shared, any user for per-user). The SPA calls
   `POST /api/mcp-servers/{id}/oauth/start` (CSRF-protected).
2. The server runs discovery. Without a pre-registered client, it registers one with
   `redirect_uri = PUBLIC_URL/api/mcp-oauth/callback`. It creates the PKCE verifier and `state`.
3. Table `mcp_oauth_state` keeps: SHA-256 of `state`, server id, user id, mode, encrypted PKCE
   verifier, expected issuer, expiry (10 minutes). It is single use.
4. The response carries the authorization URL; the SPA opens it in a popup. If the popup is
   blocked, the SPA navigates the tab and the callback redirects back to the page it came from.
5. `GET /api/mcp-oauth/callback?code&state`. Refused unless the state exists, is unexpired and
   unused, belongs to the user of the current session, and the issuer matches the expected one
   (mix-up protection). Then the code is exchanged and the tokens stored.
6. The callback page posts a message to its opener (same origin only) and closes; the SPA
   refreshes the connection status.
7. Refresh: before a call, a token that expires within 60 seconds is refreshed under a row lock
   (`SELECT ... FOR UPDATE` on the credential), so two workers never spend the same rotating
   refresh token. A failed refresh, or a 401 `invalid_token` after refresh, marks the credential
   `expired`; the UI shows "reconnect".
8. Discovered endpoints (authorization, token, registration) must be `https`, unless the MCP
   server URL itself is `http` (local dev). Their hosts are not otherwise restricted: only
   platform admins enter server URLs.

Audit events: server created, updated, deleted; credential connected, disconnected; refresh
failed. No secret in any event.

## 6. Per-user credentials in the detective

- Each model turn runs with the identity of the user who triggered it: the case author for the
  initial run, the acting user for a human action on the case.
- A per-user server the user has not connected (or whose credential expired) is hidden from the
  model for that turn. The run records "source X unavailable: not connected by <user>" and the
  case view shows "Connect X to include it".
- Evidence fetched through a user's credential is visible to everyone who can see the case, as
  all evidence is. It is labelled "fetched with <user>'s account". Partitioning evidence per
  user was rejected: it breaks shared investigation, the point of a case.
- Background jobs never use a per-user credential of someone other than the user who triggered
  the turn.

## 7. UI

- Admin settings, "MCP servers": list of file and database servers with status; "Add server"
  form (id, name, URL, auth kind, credential mode, header name, scopes, optional pre-registered
  client); "Test" lists the tools found; edit, disable, delete.
- "My connections", for every user: per-user servers with connect / disconnect and status.

## 8. Tests

- Crypto: round trip; tampered ciphertext, wrong key, and ciphertext moved to another row
  (associated data) are refused.
- Store: credential CRUD, unique (server, user, kind), cascade on server delete.
- OAuth integration test against an in-process fake authorization server and fake MCP server:
  discovery, dynamic registration, callback success; refused for replayed state, another user's
  state, expired state, wrong issuer; refresh rotation under two concurrent callers spends the
  refresh token once; failed refresh marks the credential expired.
- API: no response contains a secret (key, token, client secret).
- Policy: only `ManagePlatform` manages servers and shared credentials; a user manages only
  their own per-user credentials.
- Detective: a per-user server without the triggering user's credential is absent from the tool
  list and recorded as unavailable.

## 9. Security claims to add to `SECURITY.md`

Each points to its test in section 8: credentials encrypted at rest and bound to their row; no
secret in API responses or logs; OAuth state single use, user-bound, time-limited; issuer
checked; only platform admins add server URLs. Not protected: a compromised `SECRETS_KEY` or a
database dump taken together with it exposes every credential.
