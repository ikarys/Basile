# MCP-only connectors Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make MCP the only connector type, authenticate sources with encrypted custom headers, ship a 10-entry MCP catalogue, and fold large sources into one prompt line.

**Architecture:** Headers replace the single API key: one SecretBox-sealed JSON blob per `mcp_server` row, opened by `mcp_reload` and passed to rmcp `custom_headers`. The REST mode (`rest.rs`, column, UI) is deleted. The prompt catalog folds a source above 20 enabled tools; `mcp_tools` lists that source's tools on demand.

**Tech Stack:** Rust (Axum, rango-orm, rmcp 3.12, aes-gcm via `SecretBox`), React + TypeScript.

**Spec:** `docs/superpowers/specs/2026-12-06-mcp-only-connectors-design.md`

## Global Constraints

- Every stored secret is encrypted at rest with `SecretBox` (row id as associated data); no plaintext fallback. Without `SECRETS_KEY`, saving headers returns `ApiError::BadRequest("secrets_key_missing")`.
- The API returns header names, never values. On edit, an empty value keeps the stored one.
- Refused header names (case-insensitive): `Host`, `Content-Length`, `Content-Type`, `Accept`, `Connection`, `Transfer-Encoding`, `Cookie`, `Mcp-Session-Id`, `Mcp-Protocol-Version`. Names must be RFC 9110 tokens. Values: visible ASCII plus space and tab, no CR or LF.
- Fold threshold: `const FOLD_ABOVE: usize = 20;` (enabled tools per source).
- Catalogue entries: Grafana, VictoriaLogs, VictoriaMetrics, Kubernetes, Logchef, ArgoCD, Azure, Opsgenie, GitLab, Confluence; each header cited from the server's docs in a YAML comment.
- Basile never asks for or shows server internals (tool definitions, operations, auth kind).
- Migrations via `just makemigrations`; `just lint` checks they are in sync.
- Checks before done: `just test`, `just lint`, `cargo fmt --all --check`, `just secrets`.
- Commits end with `Assisted-by: Claude Code:claude-opus-5-5` and `Assisted-by: local:qwen4-35b-a3b` when the local model wrote code.

## Review Focus

- A header value containing `\r\n` sent through the update route (not only create) must be refused — test in Task 1 covers both routes.
- Editing a source and renaming one header while leaving its value empty: the value has no stored match, so the edit is refused with `header_value_required` rather than sending an empty header — Task 1 test.
- Two headers with the same name differing only in case must be refused (`duplicate_header`) — Task 1 test.
- A row whose sealed blob fails to open (key rotated) must leave that server out with a warning, never crash reload or send it without headers — Task 2 test.
- `mcp_tools` called with a `source` that is not folded or unknown returns a short error text, not a panic or the whole catalog — Task 5 test.

---

### Task 1: Header model, validation and sealed storage

**Files:**
- Create: `crates/domain/src/headers.rs` (pure validation, no IO); export from `crates/domain/src/lib.rs`
- Modify: `crates/store/src/models.rs:149` (add `headers: Option<FieldBytes>`, drop `rest`; `api_key` stays until the next release), `crates/store/src/mcp_servers.rs`, new migration from `just makemigrations`
- Modify: `crates/server/src/mcp_servers_api.rs` (forms, `seal`, list output)
- Modify: `crates/server/src/main.rs` or startup path: one-shot token → header migration
- Test: `crates/domain/src/headers.rs` unit tests, `crates/server/tests/mcp_servers.rs`

**Interfaces:**
- Produces:
  - `domain::headers::Header { name: String, value: String }` (Serialize/Deserialize; `Debug` prints the name and `***`).
  - `domain::headers::check(headers: &[Header]) -> Result<(), &'static str>` — error codes `header_name_invalid`, `header_name_reserved`, `header_value_invalid`, `duplicate_header`.
  - `domain::headers::merge(stored: &[Header], edit: &[Header]) -> Result<Vec<Header>, &'static str>` — an empty edit value takes the stored value of the same name (case-insensitive); none stored → `header_value_required`. Names absent from `edit` are removed.
  - Store: `NewServer.headers: Option<Vec<u8>>`, `ServerUpdate.headers: Option<Vec<u8>>` (`None` = keep). `KeyChange` is deleted.
  - API JSON: forms take `headers: [{name, value}]`; list returns `header_names: [string]`. Fields `api_key`, `api_key_configured`, `kind`, `rest` are gone.

- [ ] **Step 1: Write the failing domain tests** in `headers.rs`: `refuses_reserved_names` (each of the 9 names, also lower-case), `refuses_crlf_in_value` (`"a\r\nX-Evil: 1"`), `refuses_invalid_name` (`"X Bad"`, `""`, `"Ä"`), `refuses_duplicate_case_insensitive` (`Authorization` + `authorization`), `accepts_private_token` (`PRIVATE-TOKEN: glpat-x`), `merge_keeps_empty_value`, `merge_refuses_empty_unknown`, `debug_hides_value`.
- [ ] **Step 2: Run** `cargo test -p domain headers` — expect FAIL (module missing).
- [ ] **Step 3: Implement** `check`, `merge`, and the redacting `Debug` impl.
- [ ] **Step 4: Run** `cargo test -p domain headers` — expect PASS.
- [ ] **Step 5: Schema.** Add `headers`, drop `rest` on the model, run `just makemigrations` (one new migration). Update `mcp_servers.rs` insert/update (`headers = COALESCE($n, headers)`).
- [ ] **Step 6: Startup conversion (expand/contract).** Migrations run in a Helm job before the server, and only the server holds the key, so this release keeps the `api_key` column (unused once converted); dropping it is a migration in the next release. Implement `store::mcp_servers::convert_legacy_keys(db, secrets: &SecretBox) -> Result<usize>`: for each row with `api_key` set and `headers` null, open the key, seal `[{Authorization, "Bearer <key>"}]`, write `headers`, set `api_key` to null, in one transaction per row. Call it once at startup when `config.secrets` is set; log only the count.
- [ ] **Step 7: Write the failing server tests** in `crates/server/tests/mcp_servers.rs`: `legacy_key_becomes_bearer_header`, `headers_never_returned` (body contains `header_names` and not the value), `crlf_header_refused_on_create_and_update`, `edit_with_empty_value_keeps_header`, `renamed_header_with_empty_value_refused`, `headers_without_secrets_key_refused`, `sealed_headers_do_not_open_on_another_row`.
- [ ] **Step 8: Implement** the API changes (`check` + `merge` before `seal`); run `cargo test -p server --test mcp_servers` — expect PASS.
- [ ] **Step 9: Commit** `feat(connectors): store source headers sealed, validated against injection`.

### Task 2: Connector sends headers; remove REST

**Files:**
- Modify: `crates/connectors/src/mcp.rs` (`token` → `headers`, `peer()` uses `custom_headers`, drop `rest`/`with_rest`/Azure paths), `crates/connectors/src/lib.rs`
- Delete: `crates/connectors/src/rest.rs`, `crates/connectors/catalogue/{opsgenie,argocd,azure}.yaml` (REST form)
- Modify: `crates/server/src/mcp_reload.rs` (`to_server` opens `headers`)
- Test: `mcp.rs` unit tests, `mcp_reload.rs` test

**Interfaces:**
- Consumes: `domain::headers::Header`.
- Produces: `McpServer::new(id, name, url, headers: Vec<Header>, allowed_tools, fan_out)`; `has_headers()` replaces `has_token()`. File servers: `token_env` builds `vec![Header { name: "Authorization", value: format!("Bearer {t}") }]`.

- [ ] **Step 1: Failing tests:** `debug_does_not_contain_header_value` (replaces `debug_does_not_contain_token`), `sends_custom_headers` (wiremock/axum test server asserts `PRIVATE-TOKEN` arrives on the MCP POST), `token_env_becomes_bearer_header`, in `mcp_reload`: `unopenable_headers_skip_the_server`.
- [ ] **Step 2: Run** `cargo test -p connectors -p server` — expect FAIL.
- [ ] **Step 3: Implement**: build `HashMap<HeaderName, HeaderValue>` from headers into `StreamableHttpClientTransportConfig::custom_headers`; delete REST code, the `rest` feature paths and their SECURITY.md row (Azure token exchange).
- [ ] **Step 4: Run** `cargo test --workspace` and `just lint` — expect PASS, no dead code warnings.
- [ ] **Step 5: Commit** `feat(connectors)!: MCP is the only connector type` (body: REST removed, no REST source in production).

### Task 3: MCP catalogue

**Files:**
- Rewrite: `crates/connectors/src/catalogue.rs`
- Create: `crates/connectors/catalogue/{grafana,victorialogs,victoriametrics,kubernetes,logchef,argocd,azure,opsgenie,gitlab,confluence}.yaml`
- Modify: `crates/server/src/mcp_servers_api.rs` (`/api/catalogue` output)
- Test: `catalogue.rs::every_entry_parses_and_passes_check` (kept name)

**Interfaces:**
- Produces: `Entry { id, name, description, category: Category, url: String, headers: Vec<HeaderField> }`, `HeaderField { name, label, prefix: String }` (prefix e.g. `"Bearer "`, may be empty). `Category`: `Observability`, `Kubernetes`, `Deployment`, `Cloud`, `Alerting`, `Code`, `Docs`.

- [ ] **Step 1:** For each entry, read the MCP server's README (WebFetch) and note the header name and the doc URL in the YAML comment. Servers that hold their own credentials (Kubernetes in-cluster, VictoriaLogs/Metrics without auth) declare `headers: []`.
- [ ] **Step 2: Failing test:** `every_entry_parses_and_passes_check` asserts 10 entries, valid ids via `mcp::valid_id`, header names pass `domain::headers::check` with a dummy value.
- [ ] **Step 3: Implement** the loader; run `cargo test -p connectors catalogue` — PASS.
- [ ] **Step 4: Commit** `feat(connectors): MCP catalogue with ten entries`.

### Task 4: Web forms

**Files:**
- Modify: `web/src/api.ts`, `web/src/pages/McpServers.tsx`, `web/src/pages/Catalogue.tsx`, `web/src/i18n/{fr,en}.ts`
- Delete: `web/src/pages/RestOperations.tsx`
- Create: `web/src/components/HeaderFields.tsx` (list of name/value rows; catalogue mode = fixed names with label and prefix, custom mode = free names with add/remove)

**Interfaces:**
- Consumes: API JSON from Task 1 and `Entry` from Task 3.

- [ ] **Step 1:** Implement with the impeccable skill's conventions and the existing CSS tokens; value inputs are `type="password"`, `autocomplete="off"`, placeholder `"(unchanged)"` when the name is in `header_names`. The prefix is prepended on submit only if the user did not type it.
- [ ] **Step 2: Run** `cd web && npm run build && npm run lint` — PASS.
- [ ] **Step 3:** Headless Chromium check on `just dev`: enable the Grafana entry, save, reload the page, confirm the value field shows `(unchanged)` and the network response holds no value.
- [ ] **Step 4: Commit** `feat(web): header fields for catalogue and custom sources`.

### Task 5: Lazy catalog

**Files:**
- Modify: `crates/precinct/src/prompt.rs` (`catalog`, `mcp_tools` schema), `crates/precinct/src/run.rs` (`resolve_meta`, `tool_schemas`)

**Interfaces:**
- Produces: `prompt::catalog(specs)` emits for a folded source `- <source>: <n> tools ( call mcp_tools with server only to list them)`. `mcp_tools` schema: `server` required, `tools` optional. Without `tools`: returns `prompt::source_lines(specs, server)`, the per-tool lines `catalog` would have printed; error text `unknown server` if absent.

- [ ] **Step 1: Failing tests** in `prompt.rs`/`run.rs`: `twenty_tools_stay_listed`, `twenty_one_tools_fold_to_one_line`, `mcp_tools_without_tools_lists_source`, `mcp_tools_unknown_server_is_an_error_text`, and the existing schema-lookup test still passes with `tools`.
- [ ] **Step 2: Run** `cargo test -p precinct` — FAIL.
- [ ] **Step 3: Implement**; `const FOLD_ABOVE: usize = 20;` in `prompt.rs`. A source row has no description column; the folded line uses the source name and tool count only, which is enough to route the model (deviation from spec 3.3, noted in the commit).
- [ ] **Step 4: Run** `cargo test -p precinct` — PASS.
- [ ] **Step 5: Commit** `feat(precinct): fold sources above 20 tools into one prompt line`.

### Task 6: Charter and real run

**Files:**
- Modify: `SECURITY.md` (line 15 wording, line 31 rotation note, line 54 test names, new row "HTTP header injection / smuggling through source headers" pointing to Task 1 tests, remove the Azure row), `docs/platform-design.md` connector section

- [ ] **Step 1:** Update the docs; run `just test`, `just lint`, `cargo fmt --all --check`, `just secrets` — all PASS.
- [ ] **Step 2: Real run, before/after:** on `main` then on this branch, with Grafana enabled, run `/tmp/basile-chat/ask.sh` on the kopia question; record prompt tokens of the first model call, total tokens and model calls in the final commit body.
- [ ] **Step 3: Commit** `docs: security claims for source headers` and push the branch.

## Next release

- Drop `mcp_server.api_key` once every deployment has started this release (conversion done).
