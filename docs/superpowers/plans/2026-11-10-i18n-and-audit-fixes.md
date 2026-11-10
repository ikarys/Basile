# i18n and P1-start Audit Fixes Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close the audit findings deferred to the start of P1 and make the UI translatable (English and French), before the agent code lands on top.

**Architecture:** The server work tightens existing boundaries:
- `store` owns every SQL call;
- audit actions are typed;
- denials are audited inside `CurrentUser::require`;
- the API returns stable error codes.

The web UI gets typed dictionaries (`en.ts`, with `fr.ts` typed against it), native `Intl` formatting and a locale context. The user's locale preference is one nullable column on `app_user`.

**Tech Stack:** Rust (Axum 0.8, rango-orm 0.2, sqlx 0.9 inside `store` only, tower-http 0.6), React 19 + TypeScript + Vite, no new runtime dependency.

**Spec:** `docs/superpowers/specs/2026-11-10-brain-design.md`, section 15 (i18n) and section 18 item 0. The findings come from `audit/2026-11-10-security.md` (findings 1–3, CSRF one-liner) and `audit/2026-11-10-architecture.md` (findings 2, 4, 6–12).

## Global Constraints

- All repository text in English. The user is spoken to in French; UI strings exist in `en` and `fr`.
- EN is the default locale; FR ships at start.
- Native `Intl` only; no i18n dependency.
- Built-in prompts stay in English. "The agent answers in the question's language" lands with the agent loop (sub-project 2), not here.
- A missing key in `fr.ts` must fail `npm run typecheck`. Never use `tsc -b`.
- Truncate by character, never by byte.
- Secrets, session tokens, CSRF tokens and OIDC `code`/`state` values never appear in a log line or an API response.
- Authorization goes only through `policy::can`. Every denial writes an `access.denied` audit row.
- No new crate dependency, except tower-http's `trace` feature (an existing dependency).
- Before a task is done:
  - `just test`
  - `just lint`
  - `cargo fmt --all --check`
  - `just secrets`
  - `cd web && npm run typecheck` (for web tasks)
- Commit trailers name every tool used, for example `Assisted-by: Claude Code:claude-opus-5-5`, `Assisted-by: local:qwen3.8-27b`, and `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

1. **Request tracing logs the query string of `/auth/callback?code=…&state=…`.** The span must record the path only. Task 6 adds `trace_span_omits_query`.
2. **A login overwrites the stored locale.** `upsert_on_login` must leave `locale` alone. Task 8 adds `login_keeps_locale`.
3. **The browser sends `fr-CA`, `zh-Hant-TW` or an empty `navigator.languages`.** `fr-*` maps to `fr`; anything unsupported falls back to `en`. Task 9 makes `resolveLocale` a pure function and checks it in a browser check, because there is no UI test runner (see the T4 exception in `VIBECODING.md`).
4. **A CJK or emoji display name is cut mid-character.** This happens in the avatar initials (`App.tsx:125`) and in `short_error`. Tasks 7 and 9 cover it.
5. **A viewer floods denials and the audit table grows.** Accepted for now: each row is small and rate limiting comes with the P1 login throttle. Task 3 writes one row per denied request and no more.

---

### Task 1: Store owns all SQL

**Files:**
- Modify:
  - `crates/store/src/lib.rs`
  - `crates/server/src/lib.rs:98` (readyz)
  - `crates/server/src/error.rs:49-55`
  - `crates/server/Cargo.toml:24`
- Test: `crates/store/tests/store.rs`

**Interfaces:**
- Produces: `alert_sleuth_store::{ping, begin, acquire, commit}` (signatures in Step 3), and `alert_sleuth_store::Error` (already re-exported) as the only database error the server sees.

- [ ] **Step 1:** Write the test `ping_succeeds_on_live_pool` in `crates/store/tests/store.rs`. It connects to `TEST_DATABASE_URL` and asserts `alert_sleuth_store::ping(&pool).await.is_ok()`.
- [ ] **Step 2:** Run `cargo test -p alert-sleuth-store ping_succeeds`. Expected: FAIL, `ping` not found.
- [ ] **Step 3:** Implement `pub async fn ping(pool: &PgPool) -> Result<()>` in `crates/store/src/lib.rs` (`SELECT 1`). Make readyz call it. Delete `impl From<sqlx::Error> for ApiError`. Add `store::begin(pool: &PgPool) -> Result<Transaction<'static, Postgres>>` and `store::acquire(pool: &PgPool) -> Result<PoolConnection<Postgres>>` (sqlx errors mapped into the store `Error`, types re-exported from store), and `store::commit(tx) -> Result<()>`; server calls these instead of the pool methods. Remove `sqlx` from `crates/server/Cargo.toml`.
- [ ] **Step 4:** Run `cargo test --workspace && cargo tree -p alert-sleuth-server -e normal --depth 1 | grep -c sqlx`. Expected: tests pass, the count is `0`.
- [ ] **Step 5:** Commit: `Move the remaining SQL behind store; drop sqlx from server`.

### Task 2: Typed audit actions; audit endpoint out of lib.rs

**Files:**
- Create: `crates/server/src/audit_api.rs`
- Modify:
  - `crates/store/src/audit.rs`
  - `crates/server/src/lib.rs` (route only)
  - `crates/server/src/auth.rs`
  - `crates/server/src/connections.rs`
  - `crates/domain/src/policy.rs`
- Test:
  - `crates/store/src/audit.rs` (unit), `crates/store/tests/store.rs`
  - `crates/server/tests/api.rs`

**Interfaces:**
- Produces:
  - `store::audit::AuditAction { AuthLogin, AuthLogout, AccessDenied, LlmTest }` with `as_str()`, mapped to `"auth.login"`, `"auth.logout"`, `"access.denied"` and `"llm.test"`.
  - `NewAuditEvent.action: AuditAction`.
  - `domain::policy::Action::as_str()`, mapped to `"view_portal"`, `"run_tool"`, `"view_audit"` and `"manage_platform"`.
  - `audit::MAX_LIMIT: i64 = 500`, the only clamp.

- [ ] **Step 1:** Write the unit test `audit_action_strings_are_stable`, asserting the four strings above. Write `action_strings_are_stable` in `policy.rs`. Write `audit_round_trips_cjk` in `crates/store/tests/store.rs`: record an event with `actor_name` `山田太郎` and details `{"note":"監視 🔥"}` → `list` returns both unchanged.
- [ ] **Step 2:** Run `cargo test -p alert-sleuth-store audit_action && cargo test -p alert-sleuth-domain action_strings`. Expected: FAIL, the types are missing.
- [ ] **Step 3:** Add the enum and `as_str`. Replace the string literals at every `audit::record` call. Move `audit_handler`, `AuditQuery`, `AuditEventResponse` and `AuditListResponse` to `audit_api.rs` unchanged, except:
  - the handler no longer clamps (`store::audit::list` does);
  - `next_before_id` uses `usize::try_from(limit)` instead of `limit as usize`.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS. The existing `/api/audit` tests are unchanged and green.
- [ ] **Step 5:** Commit: `Type audit actions; move the audit endpoint out of lib.rs`.

### Task 3: Audited denials

**Files:**
- Modify:
  - `crates/server/src/auth.rs` (`CurrentUser::require`)
  - every handler calling `require` (7 calls)
- Test: `crates/server/tests/api.rs`

**Interfaces:**
- Consumes: `AuditAction::AccessDenied`, `Action::as_str()` (Task 2).
- Produces: `CurrentUser::require(&self, state: &AppState, action: Action) -> ApiResult<()>` (async). On denial it writes one audit row with:
  - actor = the subject;
  - action `access.denied`;
  - target = `action.as_str()`;
  - outcome `Denied`;
  - details `{}`.

  It also emits `tracing::warn!(target: "authz", subject, action)`, then returns `ApiError::Forbidden`.

- [ ] **Step 1:** Write `viewer_denied_audit_is_recorded`: a viewer GETs `/api/audit` → 403, then exactly one `access.denied` row exists for that subject with target `view_audit`.
- [ ] **Step 2:** Run `cargo test -p alert-sleuth-server viewer_denied_audit`. Expected: FAIL, 0 rows.
- [ ] **Step 3:** Implement. If the audit write fails, still return `Forbidden` and log the error. A failed audit write must never turn a denial into an allow or a 500.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS.
- [ ] **Step 5:** Commit: `Audit every authorization denial`.

### Task 4: Security tests (cookie flags, 401 on every /api route, operator llm-test, constant-time CSRF)

**Files:**
- Modify: `crates/server/src/auth.rs` (CSRF comparison)
- Test:
  - `crates/server/tests/http.rs`
  - `crates/server/tests/connections.rs`
  - `crates/server/tests/oidc.rs`
  - `crates/server/src/auth.rs` (unit)

**Interfaces:**
- Produces: `fn tokens_equal(a: &str, b: &str) -> bool` (private, in auth.rs). It returns false on a length mismatch, then XOR-folds every byte so the time does not depend on where the tokens differ.

- [ ] **Step 1:** Write the tests:
  - `session_cookie_flags` (oidc.rs, after the login round trip). The `as_session` Set-Cookie contains `HttpOnly`, `SameSite=Lax` and `Path=/`. It contains `Secure` exactly when `config.cookie_secure` is true; run the test with both values.
  - `every_api_route_requires_a_session` (http.rs). Loop over `GET /api/me`, `/api/tools`, `/api/audit`, `/api/connections`, `/api/usage` and `POST /api/connections/llm-test` with no cookie. Each returns 401 with body `{"error":"unauthenticated"}`. A comment says new routes must be added here.
  - `operator_cannot_test_llm_and_no_usage_is_written` (connections.rs). An operator with a valid CSRF token POSTs to llm-test with an LLM configured → 403, and the `ai_usage` row count for that subject is 0.
  - `tokens_equal_cases` (unit). Equal → true; same length with a different last byte → false; different length → false; empty vs empty → true.
- [ ] **Step 2:** Run `cargo test --workspace`. Expected: only `tokens_equal_cases` fails to compile. The other tests pin existing behaviour and pass; if one fails, that is a real bug, so fix it.
- [ ] **Step 3:** Implement `tokens_equal`, and use it in place of the `!=` in the CSRF check.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS.
- [ ] **Step 5:** Commit: `Test cookie flags, session on every API route, operator llm-test; constant-time CSRF compare`. Name the class in the body: CSRF/session fixation, authz bypass, timing side channel.

### Task 5: llm.test usage and audit in one transaction; configurable LLM timeout

**Files:**
- Modify:
  - `crates/server/src/ai.rs`
  - `crates/server/src/connections.rs:141-262`
  - `crates/connectors/src/llm.rs` (`LlmConfig`)
  - `crates/server/src/config.rs`
  - `deploy/helm` values/README if they list LLM env vars
- Test:
  - `crates/server/tests/connections.rs`
  - `crates/server/src/config.rs` (unit)

**Interfaces:**
- Produces:
  - `ai::chat(state: &AppState, system: &str, user: &str) -> ApiResult<Completion>`. It makes the LLM call only and holds no connection during the call.
  - `ai::record_usage(conn: &mut PgConnection, actor: &str, tool: &str, model: &str, completion: &Completion) -> ApiResult<()>`.
  - `LlmConfig.timeout: Duration`, read from `LLM_TIMEOUT_SECS`. The default is 120. A value outside `1..=600` makes `Config::from_lookup` return an error naming the variable.
  - `chat_json` is removed; llm-test is its only caller.

- [ ] **Step 1:** Write the tests:
  - `llm_test_writes_usage_and_audit_together` (connections.rs, with the existing mock LLM). After a successful POST, exactly one `ai_usage` row and one `llm.test` audit row exist for the subject.
  - `llm_timeout_default_and_bounds` (config.rs). Unset → 120 s; `"30"` → 30 s; `"0"` and `"601"` → error.
- [ ] **Step 2:** Run the two tests. Expected: the config test fails (no field). The usage test may already pass; it pins the result before the refactor.
- [ ] **Step 3:** Implement. In llm_test: call `ai::chat`, then open one transaction, call `record_usage` and `audit::record(LlmTest, Ok, …)`, and commit; then run `extract_json`. Usage is still committed when the reply is not JSON, because the tokens were spent. On an `Internal` error from `chat`, only the `Error` audit row is written, since no tokens are known. `Llm::chat` uses `config.timeout`.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS.
- [ ] **Step 5:** Commit: `Write llm.test usage and audit in one transaction; LLM_TIMEOUT_SECS`.

### Task 6: Request tracing and session purge

**Files:**
- Modify:
  - `crates/server/Cargo.toml` (tower-http features plus `"trace"`)
  - `crates/server/src/lib.rs` (router layer)
  - `crates/server/src/main.rs` (purge task)
- Test:
  - `crates/server/src/lib.rs` (unit)
  - `crates/store/tests/store.rs`

**Interfaces:**
- Produces:
  - `fn request_span(request: &Request<Body>) -> tracing::Span`. It is `info_span!("http", method, path = request.uri().path())`; it never records the query, headers or cookies.
  - `TraceLayer::new_for_http().make_span_with(request_span)`.
  - A `tokio::spawn` loop in main that calls `sessions::purge_expired` every hour, logging the count at info and errors at warn. The interval is not configurable: YAGNI.

- [ ] **Step 1:** Write the tests:
  - `trace_span_omits_query` (unit). Use a `tracing` test subscriber, or read the span's recorded fields through a `tracing_subscriber::fmt` writer into a buffer. A request to `/auth/callback?code=SECRET&state=S2` produces output containing `/auth/callback` and not containing `SECRET`.
  - `purge_expired_removes_only_expired` (store.rs). One expired session and one valid session → the purge returns 1 and the valid session is still found.
- [ ] **Step 2:** Run them. Expected: the trace test fails (no `request_span`). The purge test may pass; it pins the result.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS.
- [ ] **Step 5:** Commit: `Add path-only request tracing and an hourly session purge`. The body names the class: secret leakage via logs.

### Task 7: Stable API error codes

**Files:**
- Modify:
  - `crates/server/src/error.rs`
  - `crates/server/src/auth.rs:157-179`
  - `crates/server/src/connections.rs`
  - `web/src/api.ts` (HttpError keeps `code`)
- Test:
  - `crates/server/tests/http.rs`
  - `crates/server/src/connections.rs` (unit)

**Interfaces:**
- Produces: `ApiError::BadRequest(&'static str)`, holding a code, not prose. The JSON body is `{"error": "<code>"}`. The closed set of codes is:
  - `unauthenticated`
  - `forbidden`
  - `internal`
  - `llm_not_configured`
  - `login_failed`
  - `invalid_login_state`
  - `invalid_locale`

  It is listed once in a doc comment on `ApiError`. `Internal` still logs the cause server-side and returns only `internal`.
- `web/src/api.ts`: `HttpError(status: number, code?: string)`.

- [ ] **Step 1:** Write the tests:
  - `forbidden_body_is_a_code` (http.rs): a viewer on `/api/audit` → `{"error":"forbidden"}`.
  - `llm_not_configured_code` (connections.rs): an admin POSTs to llm-test with no LLM → 400 `{"error":"llm_not_configured"}`.
  - `short_error_counts_characters` (unit): 300 × `"監"` → 200 chars, valid UTF-8; 300 × `"🔥"` → 200 chars.
- [ ] **Step 2:** Run them. Expected: `llm_not_configured_code` fails (the body is prose today); the other two pin current behaviour.
- [ ] **Step 3:** Implement. Update existing test assertions that matched the old prose. This changes the wording only, not the strength of the test; say so in the commit body.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS.
- [ ] **Step 5:** Commit: `Return stable error codes from the API`.

### Task 8: Per-user locale preference

**Files:**
- Modify:
  - `crates/store/src/models.rs` (`AppUser`)
  - `crates/store/src/users.rs`
  - `crates/server/src/lib.rs` (MeResponse plus route)
- Create: `crates/store/migrations/0003_auto.sql` (generated by `rango makemigrations`, plus the snapshot update)
- Test:
  - `crates/store/tests/store.rs`
  - `crates/server/tests/http.rs`

**Interfaces:**
- Produces:
  - `AppUser.locale: Option<FieldVarchar<2, 35>>`.
  - `users::set_locale(conn, id: Uuid, locale: Option<&str>) -> Result<()>`.
  - `MeResponse.locale: Option<String>`.
  - `PUT /api/me/locale`, with body `{"locale": "en" | "fr" | null}`. It needs a session and CSRF, and `ViewPortal`. It answers 204, or 400 `invalid_locale` for anything outside `SUPPORTED_LOCALES: &[&str] = &["en", "fr"]` (a constant in `lib.rs`).

- [ ] **Step 1:** Write the tests:
  - `login_keeps_locale` (store.rs): upsert, `set_locale(Some("fr"))`, upsert again → locale is still `fr`.
  - `locale_round_trip` (http.rs): PUT `fr` → 204; GET `/api/me` → `"locale":"fr"`; PUT `"xx"` → 400 `invalid_locale`; PUT without CSRF → 403.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Add the field. Run `rango makemigrations -m crates/store/migrations` and check that the SQL adds one nullable column. Make sure `upsert_on_login`'s `ON CONFLICT` does not set `locale`. Add the handler.
- [ ] **Step 4:** Run `just migrate && cargo test --workspace`. Expected: PASS.
- [ ] **Step 5:** Commit: `Store a per-user locale preference`.

### Task 9: Web i18n (dictionaries, Intl, locale switch, CJK fonts)

**Files:**
- Create:
  - `web/src/i18n/en.ts`
  - `web/src/i18n/fr.ts`
  - `web/src/i18n/index.tsx`
- Modify:
  - `web/src/main.tsx`
  - `web/src/App.tsx`
  - `web/src/Home.tsx`
  - `web/src/Audit.tsx`
  - `web/src/Connections.tsx`
  - `web/src/SignIn.tsx`
  - `web/src/api.ts`
  - `web/src/index.css`
  - `web/index.html`

**Interfaces:**
- Consumes: `MeResponse.locale`, `PUT /api/me/locale`, and the error codes (Tasks 7–8).
- Produces:
  - `en.ts`: `export const en = { … }` with nested sections (`nav`, `home`, `audit`, `connections`, `signIn`, `errors`, `common`). Counted strings are functions, for example `events: (n: number) => string`, built with `Intl.PluralRules`.
  - `export type Messages = typeof en`.
  - `fr.ts`: `export const fr: Messages = { … }`. The typecheck fails on a missing key and on an extra one.
  - `index.tsx`:
    - `type Locale = "en" | "fr"`;
    - `resolveLocale(preference: string | null | undefined, languages: readonly string[]): Locale`. It takes the preference if supported, else the first language whose primary subtag is `en` or `fr`, else `"en"`;
    - `LocaleProvider`;
    - `useI18n(): { t: Messages; locale: Locale; setLocale(l: Locale): Promise<void>; formatDate(d: Date | string): string; formatNumber(n: number): string; errorMessage(e: unknown): string }`.
  - The provider sets `document.documentElement.lang` on every change.
  - `setLocale` PUTs the preference, then switches.
  - `errorMessage` maps `HttpError.code` through `t.errors`, falling back to `t.errors.unknown`.
  - A language switch (English / Français, each label in its own language) goes in the user menu.

- [ ] **Step 1:** Create `en.ts`, `fr.ts` and `index.tsx`. Move every user-visible string from the six components into `en`, and translate it in `fr`. Replace the date and number formatting with `Intl.DateTimeFormat`/`Intl.NumberFormat` through `formatDate`/`formatNumber`. Build the avatar initials (`App.tsx:125`) from `Array.from(name)`, which splits by code point and not by UTF-16 unit.
- [ ] **Step 2:** In `index.css`, append the CJK fallbacks to `--font-sans` and `--font-display`: `"Noto Sans CJK SC", "PingFang SC", "Hiragino Sans", "Microsoft YaHei", "Malgun Gothic", sans-serif`.
- [ ] **Step 3:** Run `cd web && npm run typecheck`. Expected: PASS. Then delete one key from `fr.ts`, rerun and expect FAIL, and restore the key.
- [ ] **Step 4:** Check that no string literal is left in JSX: `grep -nE '>[^<{]*[A-Za-z]{3,}[^<{]*<' web/src/*.tsx`. Expected: no user-visible English left, only brand names such as "alert-sleuth".
- [ ] **Step 5:** Browser check (`just dev`):
  - switch to Français → the page is French and `<html lang="fr">`;
  - reload → it stays French (the server preference);
  - set the dev user's name to `山田太郎` through `docker exec -i devpg psql -U dev -d alert_sleuth` → the initials show `山田` and the CJK glyphs render;
  - in the browser console, `resolveLocale(null, ["fr-CA"])` gives `"fr"` and `resolveLocale(null, [])` gives `"en"`, through a temporary `window` export that is removed afterwards.

  Take a screenshot of the French home page.
- [ ] **Step 6:** Commit: `Translate the UI (en, fr) with typed dictionaries and Intl`.

### Task 10: Documents (role freeze, ADRs, claims, audit decisions)

**Files:**
- Create:
  - `docs/adr/0003-raw-sql-beside-rango.md`
  - `docs/adr/0004-server-side-sessions-and-dev-auth.md`
- Modify:
  - `SECURITY.md`
  - `ARCHITECTURE.md`
  - `audit/2026-11-10-security.md` (Decisions)
  - `audit/2026-11-10-architecture.md` (Decisions)

- [ ] **Step 1:** Write ADR 0003: the context is that audit listing and usage totals need keyset pagination and aggregates that rango 0.2 does not express. The decision is raw SQL inside `store` only, parameterised and never formatted (SQL injection class). The consequences: every raw query has a store test.
- [ ] **Step 2:** Write ADR 0004 on server-side sessions:
  - only a SHA-256 hash of the token is stored;
  - logout revokes instantly;
  - roles are frozen at login (removal from an IdP group applies when the session expires, `SESSION_TTL_HOURS`);
  - `dev-auth` is compiled only with the feature under `debug_assertions` and is never enabled by the Dockerfile.
- [ ] **Step 3:**
  - In SECURITY.md, point each reworded claim to its new test: the cookie flags, every API route, the operator llm-test, audited denials, the CSRF constant-time comparison and trace redaction.
  - In ARCHITECTURE.md, state the role freeze and that `server` has no SQL.
  - In both audit reports, set each deferred decision to its commit.
- [ ] **Step 4:** Run `just test && just lint && cargo fmt --all --check && just secrets`. Expected: all pass.
- [ ] **Step 5:** Commit: `Document role freeze, raw SQL and sessions ADRs; close deferred audit findings`.
