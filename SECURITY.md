# Security

## Reporting a vulnerability

Report vulnerabilities through GitHub private vulnerability reporting: "Report a vulnerability" in the Security tab of github.com/ikarys/alert-sleuth. When a report arrives, the maintainer acknowledges it within 7 days. Do not open a public issue for a vulnerability.

## What this software protects, and what it does not

It protects:

- who may use the platform: a session is required on every route except `/healthz`, `/readyz`, `/auth/sources`, the OIDC login and callback, and the local login and set-password routes.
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
- rate limiting beyond failed local logins; only those are throttled (5 failures per username and 20 per client address in 15 minutes).
- a lockout of a local account: anyone can keep it locked with 5 failed attempts per 15 minutes. This is accepted because the user bucket has no address component; keying on user and address would let distributed guessing bypass the limit. OIDC users are unaffected. Recovery: wait out the 15-minute window, or have another platform admin issue a reset link (setting the new password clears the failures). `create-admin` refuses an existing username, so it is not a recovery path.
- a leaked set-password link: it is a bearer secret valid for 7 days until used; deliver it over a channel you trust.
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
| Broken access control (teams) | `/api/*` team routes, `policy::can` | scoped policy table `crates/domain/src/policy.rs::policy_table`; cross-team 403: `crates/server/tests/admin.rs::team_admin_cannot_touch_other_team`, `crates/server/tests/admin.rs::team_admin_cannot_write_other_team_members_or_groups`, `crates/server/tests/tool_toggles.rs::team_admin_cannot_edit_other_team_policy`, `crates/server/tests/tool_toggles.rs::get_policy_is_closed_to_other_teams_and_roleless_users`; 401 loop over every route: `crates/server/tests/http.rs::every_api_route_requires_a_session` |
| Credential stuffing, brute force, user enumeration | `POST /auth/local/login` | per-username and per-address throttle in Postgres: `crates/server/tests/local_auth.rs::throttle_after_five_failures`, `crates/server/tests/local_auth.rs::throttle_keys_on_client_ip_header`, `crates/server/tests/local_auth.rs::parallel_guesses_cannot_outrun_the_user_limit`, `crates/server/tests/local_auth.rs::successful_logins_do_not_consume_the_ip_budget`; argon2id: `crates/server/tests/local_auth.rs::stored_hash_is_argon2id`; same error for unknown user, wrong password and passwordless account: `crates/server/tests/local_auth.rs::unknown_user_and_wrong_password_same_error`, `crates/server/tests/local_auth.rs::account_without_password_looks_like_unknown_user`; a dummy hash is verified for unknown users so timing does not tell them apart (**untested**: timing) |
| One-time set-password link | `POST /auth/local/set-password` | token stored hashed (`crates/store/tests/store.rs::set_token_stored_hashed`), single use, 7-day expiry; `crates/server/tests/local_auth.rs::set_password_rejects_short_and_reused_token`, `crates/server/tests/local_auth.rs::set_password_checks_the_token_before_the_password`; shown once: `crates/server/tests/admin.rs::create_account_returns_link_once`, `crates/server/tests/admin.rs::reset_link_revokes_sessions_and_hides_the_token`; expiry is checked in SQL (**no dedicated test**) |
| Untrusted MCP server metadata | tool hints from MCP servers | a missing hint means write; destructive wins over a read-only claim; a new tool that is not read-only is off until reviewed: `crates/server/tests/tool_toggles.rs::contradictory_hints_count_as_destructive`, `crates/server/tests/tool_toggles.rs::new_write_tool_is_off_and_flagged`, `crates/domain/src/tools.rs::category_from_hints`; a team layer cannot exceed the platform ceiling: `crates/server/tests/tool_toggles.rs::team_layer_cannot_exceed_ceiling` |
| Spoofed client address | `CLIENT_IP_HEADER` | only the rightmost entry is used: `crates/server/tests/local_auth.rs::throttle_keys_on_client_ip_header`; trust note below |
| Prompt injection | agent (future) | **not covered yet** |

`CLIENT_IP_HEADER` is trusted when set. Set it only behind a proxy that overwrites the header (for example `x-forwarded-for` appended by your ingress). If clients can reach the server directly or the proxy passes the header through, an attacker picks their own address and sidesteps the per-address throttle; leave it unset in that case and the socket peer is used. The Helm chart defaults it to `X-Forwarded-For` when `ingress.enabled` is true (not rendered in tests: no `helm` binary was available).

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
| Local passwords are hashed with argon2id | `crates/server/tests/local_auth.rs::stored_hash_is_argon2id` |
| Failed local logins are throttled per username and per address, across replicas | `crates/server/tests/local_auth.rs::throttle_after_five_failures`, `crates/server/tests/local_auth.rs::parallel_guesses_cannot_outrun_the_user_limit`, `crates/server/tests/local_auth.rs::successful_logins_do_not_consume_the_ip_budget`; the multi-replica case follows from the Postgres counters and has **no test** |
| Login does not reveal whether an account exists or whether a password is valid: unknown user, wrong password, no password set and a valid password on an account with no access all return the same 401 `invalid_credentials` (the last one is not counted as a failure: the guess is over, and counting it would only lock out the owner) | `crates/server/tests/local_auth.rs::unknown_user_and_wrong_password_same_error`, `crates/server/tests/local_auth.rs::account_without_password_looks_like_unknown_user`, `crates/server/tests/local_auth.rs::login_without_access_looks_like_a_bad_password` |
| A set-password link works once and the token is checked before the password | `crates/server/tests/local_auth.rs::set_password_rejects_short_and_reused_token`, `crates/server/tests/local_auth.rs::set_password_checks_the_token_before_the_password` |
| Passwords and tokens never reach audit rows | `crates/server/tests/local_auth.rs::secrets_never_reach_audit_rows` |
| A team admin cannot read or edit another team | `crates/server/tests/admin.rs::team_admin_cannot_touch_other_team`, `crates/server/tests/tool_toggles.rs::team_admin_cannot_edit_other_team_policy`, `crates/server/tests/tool_toggles.rs::get_policy_is_closed_to_other_teams_and_roleless_users` |
| A team's tool policy cannot enable more than the platform ceiling | `crates/server/tests/tool_toggles.rs::team_layer_cannot_exceed_ceiling` |
| Tool hints from MCP servers are not trusted: missing means write, destructive beats read-only, new non-read-only tools are off until reviewed, and a tool whose hint category changes loses its review | `crates/server/tests/tool_toggles.rs::contradictory_hints_count_as_destructive`, `crates/server/tests/tool_toggles.rs::new_write_tool_is_off_and_flagged`, `crates/domain/src/tools.rs::category_from_hints`, `crates/store/tests/store.rs::reclassified_tool_loses_its_review` |
| With `READ_ONLY_MODE=true`, write and destructive tools are off whatever the toggles say | `crates/server/tests/tool_toggles.rs::read_only_mode_hides_write_tools`, `crates/server/tests/tool_toggles.rs::effective_set_honours_read_only_and_unlisted` |
| Sessions are revoked on team deletion, member removal, group unmapping, reset link and set-password; a reset link also clears the old password, so it cannot be used to sign back in | `crates/server/tests/admin.rs::deleting_a_team_revokes_its_sessions`, `crates/server/tests/admin.rs::removed_member_loses_the_session`, `crates/server/tests/admin.rs::removing_a_group_mapping_revokes_the_team_sessions`, `crates/server/tests/admin.rs::reset_link_revokes_sessions_and_hides_the_token`, `crates/server/tests/admin.rs::reset_link_kills_the_old_password`, `crates/server/tests/admin.rs::set_password_clears_failures_and_sessions` |
