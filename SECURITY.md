# Security

## Reporting a vulnerability

Report vulnerabilities through GitHub private vulnerability reporting: "Report a vulnerability" in the Security tab of github.com/ikarys/alert-sleuth. When a report arrives, the maintainer acknowledges it within 7 days. Do not open a public issue for a vulnerability.

## What this software protects, and what it does not

It protects:

- who may use the platform: OIDC login is required on every route except `/healthz`, `/readyz`, and the login callback.
- what each role may do.
- the integrity of the audit trail.
- the secrets it holds: OIDC client secret, LLM key, MCP tokens.

It trusts:

- the identity provider.
- the Kubernetes cluster and its Secrets.
- the database.
- the LLM gateway operator.

It does not protect against:

- a compromised IdP or cluster admin.
- data the MCP servers return; it is shown to the model and to users as is.
- MCP tool annotations; they are declared by each server and not trusted, so read-only infrastructure credentials are the real guarantee against writes.
- prompt injection through data read by the agent; this is a known open risk and the agent is not built yet.
- rate limiting; there is no rate limiting yet.
- the dev login; the `dev-auth` feature is unsafe by design and only compiled for local development.
- roles changed in the IdP during a session; they apply at the next login, at most `SESSION_TTL_HOURS` later.

## Threat model

Paths are relative to the repository root; `file::name` is a test function in that file.

| Class | Where it could happen here | Covered by |
|---|---|---|
| Broken authentication (OIDC flow: state, nonce, PKCE, audience) | `crates/server/src/oidc.rs` | `crates/server/tests/oidc.rs` (wrong state, missing login cookie, wrong nonce, wrong audience, PKCE mismatch, IdP error) |
| Broken authorization | `/api/*` handlers, `policy::can` | `crates/domain/src/policy.rs` unit tests, `crates/server/tests/api.rs::audit_requires_admin`, `crates/server/tests/connections.rs::connections_requires_admin`, `crates/server/tests/api.rs::tools_hides_cards_above_role`, `crates/server/tests/connections.rs::operator_cannot_test_llm_and_no_usage_is_written`, `crates/server/tests/api.rs::viewer_denied_audit_is_recorded` |
| CSRF | state-changing POSTs | `crates/server/tests/http.rs::logout_requires_csrf_and_records_audit`, `crates/server/tests/connections.rs::llm_test_requires_csrf`, `crates/server/src/auth.rs::tokens_equal_cases` |
| Session theft or fixation | session cookie | HttpOnly, SameSite=Lax, Secure when PUBLIC_URL is https (`crates/server/tests/oidc.rs::session_cookie_flags`); token stored hashed by `crates/store/src/sessions.rs::hash_token`; [ADR 0004](docs/adr/0004-server-side-sessions-and-dev-auth.md); `crates/server/tests/http.rs::api_me_with_expired_session_returns_401`, `crates/store/tests/store.rs::session_lifecycle` |
| SQL injection | `crates/store` | raw SQL only in `crates/store`; placeholders only; values always bound ([ADR 0003](docs/adr/0003-raw-sql-beside-rango.md)); tests: `crates/store/tests/store.rs::audit_record_and_list`, `crates/server/tests/api.rs::audit_lists_and_filters_for_admin`, `crates/server/tests/connections.rs::llm_test_records_usage_and_audit`, `crates/store/tests/store.rs::ping_succeeds_on_live_pool`, `crates/store/tests/store.rs::purge_expired_removes_only_expired`, `crates/store/tests/store.rs::login_keeps_locale`; no fuzz test; the no-formatting rule is checked by review |
| Server-side request forgery | MCP and tools URLs | URLs come only from operator files (GitOps), not from users; `crates/server/src/tools.rs::ftp_url_rejected`; no user-supplied URL is fetched |
| Secrets in code, logs or responses | repository, logs, API | gitleaks in pre-commit and CI; `crates/connectors/src/llm.rs::config_debug_redacts_api_key`, `crates/connectors/src/mcp.rs::debug_does_not_contain_token`, `crates/server/src/lib.rs::trace_span_omits_query`, `crates/server/tests/http.rs::forbidden_body_is_a_code`; secrets only through env from a Kubernetes Secret (the Helm chart takes an existing Secret, never creates one from values) |
| Tampered audit trail | `audit_event` table | append-only: `crates/store/tests/store.rs::audit_append_only`; written in the action's transaction: `crates/store/tests/store.rs::audit_rollback` |
| Agent writing to infrastructure | MCP tool calls | allowlist enforced before connecting: `crates/connectors/src/mcp.rs::call_tool_outside_allowlist_fails_without_connecting`; read-only credentials (operator responsibility, untested) |
| Vulnerable dependencies | Cargo.lock, package-lock.json | `cargo audit` (evidence job; the two ignored advisories and why are in `.cargo/audit.toml`), `cargo deny` and `npm audit --omit=dev --audit-level=high` in CI, Dependabot |
| Clickjacking, MIME sniffing | web responses | `crates/server/tests/api.rs::security_headers_present` |
| Prompt injection | agent (future) | **not covered yet** |

## Claims and their tests

| Claim | Test |
|---|---|
| Every `/api/*` route requires a session | `crates/server/tests/http.rs::every_api_route_requires_a_session`, `crates/server/tests/http.rs::api_me_without_cookie_returns_401` |
| A user with no mapped role is refused | `crates/server/tests/http.rs::api_me_with_empty_roles_returns_403`, `crates/server/tests/oidc.rs::unmapped_groups_are_denied_and_audited` |
| The login flow rejects a forged state, an ID token with the wrong nonce or audience, and a PKCE mismatch | `crates/server/tests/oidc.rs` (the six rejection tests) |
| A successful login creates a session and an audit event | `crates/server/tests/oidc.rs::login_round_trip_creates_session_and_audit` |
| Only admins read the audit log and the connections | `crates/server/tests/api.rs::audit_requires_admin`, `crates/server/tests/connections.rs::connections_requires_admin` |
| State-changing requests need the CSRF token | `crates/server/tests/http.rs::logout_requires_csrf_and_records_audit`, `crates/server/tests/connections.rs::llm_test_requires_csrf` |
| Audit events cannot be updated or deleted by the app (a trigger: guards against application bugs, not against the database owner) | `crates/store/tests/store.rs::audit_append_only` |
| Each AI call is recorded in the usage ledger and the audit log | `crates/server/tests/connections.rs::llm_test_records_usage_and_audit`, `crates/server/tests/connections.rs::llm_test_writes_usage_and_audit_together` |
| The LLM key and MCP tokens never appear in debug output | `crates/connectors/src/llm.rs::config_debug_redacts_api_key`, `crates/connectors/src/mcp.rs::debug_does_not_contain_token` |
| An MCP tool outside the allowlist is never called | `crates/connectors/src/mcp.rs::call_tool_outside_allowlist_fails_without_connecting` |
| Without the `dev-auth` feature there is no login without OIDC | `crates/server/tests/http.rs::login_without_oidc_returns_404`; that the release image is built without the feature is checked by review of the `Dockerfile` (**untested**) |
| Required configuration is validated at startup | `crates/server/src/config.rs` unit tests |
| The session cookie is HttpOnly and SameSite=Lax, and Secure when PUBLIC_URL is https | `crates/server/tests/oidc.rs::session_cookie_flags` |
| An operator cannot test the LLM and nothing is recorded | `crates/server/tests/connections.rs::operator_cannot_test_llm_and_no_usage_is_written` |
| Every authorization denial is audited | `crates/server/tests/api.rs::viewer_denied_audit_is_recorded` |
| Request traces never contain the query string | `crates/server/src/lib.rs::trace_span_omits_query` |
| API errors return a stable code, no internal detail | `crates/server/tests/http.rs::forbidden_body_is_a_code`, `crates/server/src/error.rs::internal_body_hides_the_cause` |
| Roles are frozen at login until the session expires | **untested**: by design, see [ADR 0004](docs/adr/0004-server-side-sessions-and-dev-auth.md) |
| The locale preference accepts only en and fr | `crates/server/tests/http.rs::locale_round_trip` |
