# Extraction Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The model reads a deterministic digest of each MCP tool result, pulls raw lines on
demand with `evidence_search`, earlier turns replay only digest headers, and platform admins
tune the limits and run budgets on an Advanced page.

**Architecture:** `forensics::digest` is a pure function that replaces `compact` when evidence is
captured. Settings are a closed list in `domain::settings`, persisted in `platform_setting` by
`store::settings`, served by `settings_api.rs`. The worker reads settings at run start
(extraction limits into `Ctx`); budgets are read when the run is created and frozen in
`run.budget`. `evidence_search` is one more internal tool dispatched next to the memory tools.

**Tech Stack:** Rust (Axum 0.8, rango-orm + sqlx, Postgres), React 19, Tailwind 4.

**Spec:** `docs/superpowers/specs/2026-11-10-extraction-design.md`

## Global Constraints

- All repository text in English; UI strings in `web/src/i18n/en.ts` and `fr.ts`.
- One hand-written migration, `0009_platform_setting.sql`; `models.rs` and
  `crates/store/migrations/snapshot.json` agree with it (`rango makemigrations --check` passes).
- No new crate dependency. `forensics` adds `serde_json = "1"` (already used by the workspace).
- Settings, verbatim (key, default, min, max): `digest_max_chars` 1500/500/4000,
  `search_page_lines` 30/10/100, `search_max_chars` 3000/1000/6000, `replay_first_chars`
  200/0/1000, `run_max_steps` 30/5/100, `run_max_tool_calls` 20/1/100, `run_max_tokens`
  200000/20000/2000000, `run_max_seconds` 600/60/3600, `discovery_max_tool_calls` 60/1/200.
- Digest fixed limits: JSON depth ≤ 6, ≥ 20 non-empty lines for text logs, merge when ≤ 30 % of
  positions differ, merge stops at 500 groups, examples and record items ≤ 300 chars, records
  show top 5 values for string fields with ≤ 10 distinct values.
- Digest header, verbatim: `[digest] <shape>: <what was reduced>; raw <N> chars<, truncated at
  capture>. Use evidence_search for raw lines.` Search header, verbatim:
  `[search] evidence <id>: <m> matching lines of <n>; page <p> of <q>.`
- Earlier-turn suffix, verbatim: `(evidence <id>; use evidence_search to read it again)`.
- Search query: literal, case-insensitive, 1..=128 chars, no control characters; page ≥ 0.
- Authorization only through `user.require(&state, Action::ManagePlatform, Scope::Platform)`.
- New audit action `PlatformSettingUpdated` => `"platform.setting_updated"` (dotted like every
  other action; the spec's `platform_setting_updated` names the same event). Details:
  `{ "key", "old", "new" }`, numbers or null.
- Existing evidence rows keep their `compact`; no backfill.
- Gates before a task is done: `TEST_DATABASE_URL=postgres://dev:dev@127.0.0.1:5432/alert_sleuth_test just test && just lint && cargo fmt --all --check && just secrets && (cd crates/store && rango makemigrations --check) && (cd web && npm run typecheck && npm run build)`.
- Commit trailers: `Assisted-by: Claude Code:<model>` and
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

- A raw result whose first line is `[digest] ...` forged by the source, small enough to stay
  `compact`: in an earlier turn it must not be taken for a header. The replay keys on the digest
  being generated, not on the text. Test in Task 5.
- A JSON result that is one huge array of scalars (`[1,2,3,...]` × 50 000): text digest, within
  budget, no panic. Test in Task 1.
- `evidence_search` with a page past the end: header with `page <p> of <q>` and no lines, not an
  error. Test in Task 4.
- A settings row left in the table with a value now out of range (min raised in a later release):
  the default is used, the run does not fail. Test in Task 2.
- Two admins saving the same key at once: one row, last write wins, no 500. Test in Task 2.

---

### Task 1: forensics — `digest`

**Files:**
- Create: `crates/forensics/src/digest.rs`
- Modify: `crates/forensics/src/lib.rs` (`mod digest; pub use digest::digest;`),
  `crates/forensics/Cargo.toml` (`serde_json = "1"`)
- Test: unit tests in `crates/forensics/src/digest.rs`, fixtures inline or under
  `crates/forensics/tests/fixtures/` (small, hand-written)

**Interfaces:**
- Consumes: `compact(text, max)` from `lib.rs`.
- Produces: `pub struct Digest { pub text: String, pub header: bool }` and
  `pub fn digest(raw: &str, truncated: bool, max_chars: usize) -> Digest`. The spec's
  `digest(raw, max_chars)` gains `truncated` because the capture path knows it as a bool (no
  marker in the raw) and returns `header` because the earlier-turn replay (Task 5) must key on a
  generated header, never on text a source could forge. `text` ≤ `max_chars` chars (count chars,
  not bytes). When the whitespace-collapsed raw fits in `max_chars`, `text` is
  `compact(raw, max_chars)` and `header` is false. Otherwise the first line is the header,
  `raw <N> chars` is `raw.chars().count()`, and `header` is true.

- [ ] **Step 1: Write the failing tests**

`small_result_is_unchanged_compact`, `loki_streams_are_templated` (header starts
`[digest] logs:`, contains `lines →` and `templates`), `prometheus_matrix_is_summarised` (header
`[digest] series:`, the series with the largest relative change listed first, min/max/mean/last
present), `prometheus_vector_is_summarised`, `elastic_hits_are_log_entries` (`message` under
`_source`), `json_lines_logs_are_templated`, `rare_error_line_comes_first` (5 000 lines of one
template plus one `connection refused` line: the error template is the first template line),
`alert_list_is_records` (header `[digest] records:`, field list with top values),
`truncated_json_falls_back_to_text` (called with `truncated = true`: header contains `truncated at capture`),
`every_shape_respects_the_budget` (each fixture at max 500, 1500, 4000: `chars().count() <= max`),
`deep_nesting_does_not_panic` (10 000 nested arrays), `huge_input_is_fast` (200 000 chars of
logs, `Instant` < 1 s in a debug build), `scalar_array_is_text` (Review Focus 2),
`forged_header_is_never_first_line` (raw lines start with `[digest] fake`; the output's first
line is the generated header), `numbers_ids_and_timestamps_are_masked` (two lines differing only
in a UUID, an IPv4:port, an ISO timestamp and a number give one template with `<*>`).

- [ ] **Step 2: Run them, expect FAIL** (`cargo test -p alert-sleuth-forensics digest`:
  unresolved `digest`).

- [ ] **Step 3: Implement** shape detection in spec order (3.1), logs (3.2), series (3.3),
  records (3.4). Merge step: group by masked sequence in a `HashMap`, then for groups with the
  same token count, merge greedily into the first group within 30 % differing positions; stop
  merging once 500 groups exist. Depth-bounded recursive walk for the largest array. Lines are
  appended while they fit; the trailer (`<n> more templates (<m> lines)`, `<n> more series`,
  `<n> more items`) is reserved before filling so the total never exceeds the budget.

- [ ] **Step 4: Run the tests, expect PASS**, then the gates.

- [ ] **Step 5: Commit** `forensics: digest tool results by shape`.

---

### Task 2: Settings — domain and store

**Files:**
- Create: `crates/domain/src/settings.rs`, `crates/store/src/settings.rs`,
  `crates/store/migrations/0009_platform_setting.sql`
- Modify: `crates/domain/src/lib.rs` (`pub mod settings;`), `crates/store/src/lib.rs`,
  `crates/store/src/models.rs`, `crates/store/migrations/snapshot.json`,
  `crates/store/src/audit.rs` (`PlatformSettingUpdated`, and its line in
  `audit_action_strings_are_stable`)
- Test: unit tests in `crates/domain/src/settings.rs`; `crates/store/tests/store.rs`

**Interfaces:**
- Produces (domain):
  - `pub struct SettingDef { pub key: &'static str, pub default: i64, pub min: i64, pub max: i64 }`
  - `pub const DEFS: [SettingDef; 9]` in the Global Constraints order.
  - `pub fn def(key: &str) -> Option<&'static SettingDef>`
  - `pub fn check(key: &str, value: i64) -> Option<&'static SettingDef>`: `None` for an unknown key
    or a value outside `min..=max`.
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct Settings { pub digest_max_chars: usize,
    pub search_page_lines: usize, pub search_max_chars: usize, pub replay_first_chars: usize,
    pub run_max_steps: u32, pub run_max_tool_calls: u32, pub run_max_tokens: u64,
    pub run_max_seconds: u64, pub discovery_max_tool_calls: u32 }`
  - `impl Default for Settings` (the defaults), `Settings::from_rows(rows: &[(String, i64)]) -> Settings`
    (unknown keys ignored; a value failing `check` falls back to the default),
    `Settings::budget(&self) -> run::Budget`, `Settings::discovery_budget(&self) -> run::Budget`
    (`budget()` with `max_tool_calls = discovery_max_tool_calls`).
- Produces (store, module `settings`):
  - `pub async fn load(conn: &mut PgConnection) -> Result<Settings>`
  - `pub async fn rows(conn: &mut PgConnection) -> Result<Vec<(String, i64)>>`
  - `pub async fn set(conn: &mut PgConnection, key: &str, value: i64, by: Uuid) -> Result<Option<i64>>`
    (upsert, returns the previous stored value; raw sqlx `ON CONFLICT` like `map.rs`)
  - `pub async fn reset(conn: &mut PgConnection, key: &str) -> Result<Option<i64>>` (deletes, returns
    the previous value)
  - The store does not validate; callers pass checked values.

- [ ] **Step 1: Write the failing tests**

Domain: `defaults_match_todays_budget` (`Settings::default().budget() == Budget::DEFAULT`,
`discovery_budget().max_tool_calls == 60`), `check_refuses_unknown_and_out_of_range`
(`check("nope",1)`, `check("digest_max_chars",499)`, `check("digest_max_chars",4001)` are `None`;
500 and 4000 are `Some`), `from_rows_falls_back_on_bad_values` (Review Focus 4: a row
`("run_max_steps", 1000)` gives 30; an unknown key is ignored).
Store: `settings_set_get_reset` (set returns `None` then the old value; `load` reflects it; reset
returns the value and `load` gives the default), `concurrent_set_keeps_one_row` (Review Focus 5:
two `set` on separate connections joined with `tokio::join!`, both `Ok`, one row). Store tests use
a key no other test writes, and reset it at the end.

- [ ] **Step 2: Run them, expect FAIL** (unresolved `settings`).

- [ ] **Step 3: Implement.** Migration: `platform_setting (key VARCHAR(64) PRIMARY KEY, value
  BIGINT NOT NULL, updated_by UUID NULL, updated_at TIMESTAMPTZ NOT NULL DEFAULT now())`, no
  foreign key on `updated_by`, like `source_note.updated_by` in `0008`.

- [ ] **Step 4: Run the tests, expect PASS**, then the gates.

- [ ] **Step 5: Commit** `settings: closed list in domain, platform_setting in store`.

---

### Task 3: Settings API and budgets at run creation

**Files:**
- Create: `crates/server/src/settings_api.rs`, `crates/server/tests/settings.rs`
- Modify: `crates/server/src/lib.rs` (routes), `crates/server/src/detective/api.rs:152,222`,
  `crates/server/src/map_api.rs` (drop `DISCOVERY_TOOL_CALLS`), `crates/server/tests/http.rs`
  (`every_api_route_requires_a_session` lists the two routes), `SECURITY.md`

**Interfaces:**
- Consumes: Task 2 (`settings::{DEFS, check, def}`, `store::settings::{load, rows, set, reset}`,
  `Settings::budget`, `discovery_budget`, `AuditAction::PlatformSettingUpdated`).
- Produces:
  - `GET /api/platform/settings` → `200 [{ "key", "value", "default", "min", "max" }]` in `DEFS`
    order, `value` is the effective value.
  - `PUT /api/platform/settings/{key}` body `{ "value": i64 | null }` → `204`; unknown key, out of
    range, or a non-integer body → `400 invalid_input`; CSRF as on the other PUTs.
  - New case, follow-up and discovery store `settings.budget()` / `discovery_budget()` read in the
    same transaction that creates the run.

- [ ] **Step 1: Write the failing tests** in `crates/server/tests/settings.rs` (own binary; one
  `static LOCK: tokio::sync::Mutex<()>` held by every test; each test resets the keys it touched):
  `admin_lists_settings_with_bounds` (9 entries, `digest_max_chars` value 1500 default 1500 min 500
  max 4000), `admin_sets_and_resets_a_setting` (PUT 2000 → GET 2000; one audit row
  `platform.setting_updated` with `{"key":"digest_max_chars","old":null,"new":2000}`; PUT null →
  1500), `operator_and_viewer_get_403_and_denial_is_audited` (GET and PUT),
  `unknown_key_and_out_of_range_give_400` (`nope`, 499, 4001, `"abc"`),
  `run_tool_calls_setting_applies_to_the_next_run_only` (set `run_max_tool_calls` 1, open a case:
  its run's `budget.max_tool_calls == 1`; a run created before the change keeps 20),
  `discovery_uses_its_setting` (set `discovery_max_tool_calls` 5: the discovery run's budget has 5).

- [ ] **Step 2: Run them, expect FAIL** (404 on the routes).

- [ ] **Step 3: Implement** `settings_api.rs` on the `map_api.rs` pattern (require, transaction,
  audit, commit). Add rows to `SECURITY.md` threat model: "Broken access control (platform
  settings)" → the 403 test; "Resource exhaustion through settings" → the 400 test.

- [ ] **Step 4: Run the tests, expect PASS**, then the gates.

- [ ] **Step 5: Commit** `server: platform settings API; budgets come from settings`.

---

### Task 4: Run — digest at capture and `evidence_search`

**Files:**
- Modify: `crates/server/src/detective/run.rs` (`Ctx` gains `settings: Settings`, loaded in
  `execute()`; `compact(&raw, COMPACT_MAX_CHARS)` at line 568 becomes
  `digest(&raw, truncated, ctx.settings.digest_max_chars)`, its `text` stored as `compact` and its
  `header` added to the `tool_result` step payload as `"digest": bool`; drop `COMPACT_MAX_CHARS`; `evidence_search` arm
  in the memory dispatch), `crates/server/src/detective/mod.rs` (`memory_tools` adds the
  `evidence_search` spec to both kits, after `memory_search`), `SECURITY.md`
- Test: `crates/server/tests/detective.rs`; settings-dependent cases in
  `crates/server/tests/settings.rs`

**Interfaces:**
- Consumes: Task 1 `digest`; Task 2 `store::settings::load`, `Settings`.
- Produces: tool `evidence_search` with schema `{ evidence_id: integer (required), query: string,
  page: integer ≥ 0 }`; result recorded as a `"memory"` step `{call_id, name, text}`, counted as
  one tool call, no evidence row. Refusals use the memory tools' refusal shape. Pure helper
  `fn search_page(raw: &str, query: Option<&str>, page: usize, id: i64, lines: usize, max: usize) -> String`
  in `run.rs` (JSON raw is pretty-printed with `serde_json::to_string_pretty` before splitting;
  match with `to_lowercase().contains`; each line `"{n}: {line}"` cut at 300 chars; stop adding
  lines before exceeding `max`).

- [ ] **Step 1: Write the failing tests**
  - Unit (in `run.rs`): `search_pages_and_numbers_lines`, `search_is_literal_not_regex` (query
    `a.*b` matches only the literal), `search_pretty_prints_json`, `search_page_past_the_end_is_empty`
    (Review Focus 3: header `page 9 of 2`, no line), `search_respects_max_chars`.
  - `detective.rs`: `large_result_reaches_the_model_as_a_digest` (fake MCP returns 3 000 log lines;
    the next LLM request's tool message starts `Evidence E-` then a `[digest] logs:` line and is
    ≤ 1 500 + header-line chars), `evidence_search_reads_raw_lines` (fake LLM calls
    `evidence_search` with a query; the tool message carries `[search] evidence <id>: 1 matching
    lines` and the line), `evidence_search_refuses_another_cases_evidence`,
    `evidence_search_counts_against_the_budget` (`max_tool_calls` 1: a second call is refused by
    the budget), `evidence_search_rejects_bad_queries` (empty, 129 chars, a `\n`: refusal, run goes
    on), `secret_absent_from_digest_and_search` (token in the MCP result: neither the digest nor
    the search result contains it).
  - `settings.rs`: `digest_setting_applies_to_the_next_run` (set `digest_max_chars` 500: the
    next run's evidence `compact` is ≤ 500 chars).

- [ ] **Step 2: Run them, expect FAIL.**

- [ ] **Step 3: Implement.** Add the `SECURITY.md` rows of spec section 7 for cross-case exposure,
  ReDoS, resource exhaustion, secret leakage, each naming its test.

- [ ] **Step 4: Run the tests, expect PASS**, then the gates.

- [ ] **Step 5: Commit** `detective: digest tool results, evidence_search tool`.

---

### Task 5: Prompt — header-only replay and the system sentence

**Files:**
- Modify: `crates/server/src/detective/prompt.rs` (`SYSTEM`, `DISCOVERY_SYSTEM`,
  `earlier_turn`), `crates/server/src/detective/run.rs` (callers pass
  `ctx.settings.replay_first_chars`), `SECURITY.md` (prompt injection row gains the forged-header
  test)
- Test: unit tests in `prompt.rs`; `crates/server/tests/detective.rs`

**Interfaces:**
- Consumes: Task 4 `Ctx.settings`; the evidence text map built by `evidence_texts`
  (`"Evidence E-{id} from {source}/{tool}:\n{compact}"`).
- Produces: `pub fn earlier_turn(steps: &[(String, Value)], compact: &HashMap<i64, String>,
  replay_first_chars: usize) -> Vec<Value>`. `messages` (current turn) is unchanged.
  - `tool_result` with `"digest": true` in its payload (Task 4): line 1 of the evidence text,
    line 2 (the header), then the suffix.
  - Without the flag (small results and evidence captured before 2c): line 1 plus the first `replay_first_chars` chars of the compact, then the
    suffix.
  - A `"memory"` step named `evidence_search`: first line only. Other memory steps unchanged.
  - System sentence, appended to both constants: "A tool result starting with [digest] summarises
    a larger result; call evidence_search with its evidence id to read the raw lines."

- [ ] **Step 1: Write the failing tests**
  - `prompt.rs`: `earlier_turn_replays_digest_header_only`, `earlier_turn_cuts_small_results`
    (`replay_first_chars` 10), `earlier_turn_keeps_first_line_of_a_search`,
    `forged_digest_header_is_cut_like_any_small_result` (Review Focus 1: no `digest` flag, compact
    `[digest] fake ...`: replayed as line 1 plus the first N chars, never as a header line),
    `current_turn_is_unchanged`.
  - `detective.rs`: `follow_up_replays_tool_results_as_headers` (turn 1 digests a large result;
    turn 2's first LLM request carries the header line and the suffix, not the template lines),
    `prefix_is_stable_between_turns` still passes.

- [ ] **Step 2: Run them, expect FAIL.**

- [ ] **Step 3: Implement.**

- [ ] **Step 4: Run the tests, expect PASS**, then the gates.

- [ ] **Step 5: Commit** `detective: replay earlier tool results as their header`.

---

### Task 6: Web — Advanced page

**Files:**
- Create: `web/src/Advanced.tsx`
- Modify: `web/src/App.tsx` (nav entry "Advanced" in the Platform group next to Map, route
  `/platform/advanced`, admins only like Map), `web/src/api.ts`, `web/src/i18n/en.ts`, `fr.ts`

**Interfaces:**
- Consumes: Task 3 API.
- Produces: `api.ts` `getSettings(): Promise<Setting[]>`, `putSetting(key: string, value: number | null)`;
  `type Setting = { key: string; value: number; default: number; min: number; max: number }`.

- [ ] **Step 1: Implement** one row per setting: label and one-line help from i18n
  (`advanced.<key>.label`, `advanced.<key>.help`), `<input type="number" min max step=1>`, the
  default shown, Save (disabled when unchanged or out of range) and Reset (disabled when value is
  the default). A 400 shows the existing error style. A line under the title: changes apply to
  the next run. Follow the look of `Map.tsx`.

- [ ] **Step 2: Verify** `cd web && npm run typecheck && npm run build` pass; manual pass needs
  `just dev`, which is run only with the user's consent.

- [ ] **Step 3: Commit** `web: Advanced settings page`.
