# MCP token exchange: reach an OAuth source with the signed-in person's identity

Status: draft, 2026-12-07. Follows the MCP OAuth spec of the same day (2026-12-07-mcp-oauth-design.md).

## 1. Problem

A person already signs in to Basile with the company IdP. To reach an MCP source behind OAuth,
Basile still runs a second, interactive OAuth flow: it registers itself as a client of the
source's authorization server and sends the browser there with
`{PUBLIC_URL}/api/mcp-oauth/callback` as the redirect URI. When that authorization server is
the same IdP, the redirect URI must be added to an app registration Basile does not own. On
Entra ID this fails with `AADSTS50011` until someone edits the MCP's app registration.

The person's identity is already in Basile. Basile should use it, without a second sign-in and
without a redirect URI on the MCP side.

## 2. Decisions

- Basile never forwards its own sign-in token to a source. That token is issued for Basile, a
  correct MCP server refuses it, and the MCP specification forbids such passthrough (confused
  deputy). Basile **exchanges** it at the IdP for a token issued for the source, on behalf of
  the person.
- Two exchange grants, chosen by configuration, because IdPs differ:
  - `rfc8693`: OAuth 2.0 Token Exchange (Keycloak, Okta, Auth0, Authentik and others);
  - `entra-obo`: Entra ID's On-Behalf-Of grant (`urn:ietf:params:oauth:grant-type:jwt-bearer`,
    `requested_token_use=on_behalf_of`), since Entra does not implement RFC 8693.
  Both are one token-endpoint POST with Basile's own client credentials; they differ only in
  the form fields.
- A source gains a third authentication mode, `token_exchange`, next to `headers` and `oauth`.
- Token choice for a run, for every OAuth or token-exchange source:
  1. the **shared token**, when a platform admin connected the source for everyone;
  2. else, for a run asked for by a person, **that person's token** (exchanged, or connected by
     hand in `oauth` mode);
  3. else the source is left out of the run's toolset, with the reason shown.
  Background runs (alert, handover, scheduled discovery) have no person, so they only get a
  shared token. This reverses the current `oauth` rule, where the person's token comes first.
- The target of the exchange is set by a platform admin on the source, never taken from the
  source at run time: a source cannot make Basile mint a token for another API.
- Local accounts have no IdP token. For them a token-exchange source behaves as in step 3,
  unless a shared token exists.

## 3. Design

### 3.1 Configuration

- `OIDC_TOKEN_EXCHANGE`: `off` (default), `rfc8693` or `entra-obo`.
- The sign-in must return a token the IdP accepts as the exchange's subject:
  - `OIDC_SCOPES` adds `offline_access`, so Basile can renew the person's token;
  - for `entra-obo`, it also adds Basile's own API scope (`api://<basile-client-id>/<scope>`),
    because On-Behalf-Of needs an access token whose audience is Basile;
  - IdP side, once: Basile's client may exchange for the source's API (Entra: an API
    permission on the MCP's app registration, with admin consent; Keycloak: a token-exchange
    permission). The admin guide documents both.
- Basile's client secret is the existing `OIDC_CLIENT_SECRET`; no new secret.

### 3.2 Source

- `mcp_server.auth` accepts `token_exchange`. Such a source stores no headers and no
  registered client.
- `mcp_server.exchange_scope` (required) and `exchange_audience` (optional, for IdPs that
  expect `audience`, such as Keycloak). On a failed Test that meets OAuth metadata, the form
  pre-fills the scope from the protected-resource metadata's `scopes_supported`; the admin
  confirms it.
- A change of URL, scope or audience clears every token of the source, as a URL change does
  today.

### 3.3 Sign-in token

- At an IdP sign-in, when `OIDC_TOKEN_EXCHANGE` is not `off`, Basile keeps the access token and
  the refresh token in `user_idp_token(user_id, credentials, expires_at, updated_at)`. They are
  sealed with `SecretBox`, bound to the user id, and replaced at each sign-in.
- Logout deletes the row; deleting the user deletes it.
- When the access token has expired, Basile renews it with the refresh token. A rejected
  refresh deletes the row: the person's token-exchange sources wait for their next sign-in.

### 3.4 Exchange and storage

- On a run's first need for a person's token on a token-exchange source, Basile exchanges the
  sign-in token at the IdP's token endpoint, taken from the OIDC discovery document. The
  result goes to the existing `mcp_oauth_token` row of (source, user), so storage, sealing,
  the advisory lock and `needs_reconnect` stay as in the MCP OAuth spec.
- An expired exchanged token is exchanged again from the current sign-in token. No refresh
  token is kept for it.
- **Connect for everyone** on a token-exchange source exchanges the admin's own sign-in token
  and stores it as the shared token, with the same `needs_reconnect` when renewing fails.
  The dialog says that background runs will act with the admin's rights.
- Audited: `mcp_token.exchanged` the first time for a (source, user) pair and
  `mcp_token.exchange_failed` with the IdP's error code. Never a token.

### 3.5 Web

- The source form gets the auth mode `Signed-in user (token exchange)` with the scope and
  audience fields.
- Source card and chat Connectors panel: "Uses your sign-in", "Using the shared connection",
  or "Sign in again" when the sign-in token is gone.

## 4. Out of scope

- Forwarding the sign-in token unchanged.
- Service accounts without a person (client credentials).
- Exchange for local accounts.
- A per-team shared token.

## 5. Verification

- Backend tests, against a fake IdP and a fake MCP server in the test process:
  - `rfc8693` and `entra-obo` send the expected form fields, with Basile's client
    credentials, to the discovered token endpoint;
  - the sign-in token is sealed, does not open on another row, is replaced at sign-in, deleted
    at logout, and renewed when expired;
  - the shared token wins over a person's token; a background run never uses a person's token;
    a local account gets no exchanged token;
  - the exchange target comes from the source row only, never from metadata at run time;
  - concurrent runs exchange once per (source, user);
  - a URL, scope or audience change clears the source's tokens;
  - no token is in an API response, a log line, an audit row, or sent anywhere but the IdP
    and the source URL.
- Real check: Entra sign-in, then a chat turn on the agentgateway Grafana route in
  token-exchange mode, then again past the token's expiry. This also confirms which audience
  the gateway expects.
- `SECURITY.md`: threat-model rows for confused deputy and token passthrough, theft of the
  stored sign-in token, and an admin-shared token used by background runs; each with its test.
- No new dependency expected: the `oauth2` and `openidconnect` crates already in the
  workspace build the token request.
