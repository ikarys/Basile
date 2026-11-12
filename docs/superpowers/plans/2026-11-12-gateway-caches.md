# Gateway caches (migration step 2) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Keep the model request prefix byte-identical across turns, missions and the final budget call, and serve repeated read-tool calls across missions from a shared source-data cache that never bypasses access control.

**Architecture:** The prompt side is already mostly in place in `crates/precinct/src/prompt.rs` (sorted tools, append-only history, map frozen per turn); this step closes the one prefix break (the final call sends no tools) and pins the prefix with end-to-end tests. The source-data cache lives in precinct's tool path (`run.rs::handle_call`): a pure key/window module in precinct, an `UNLOGGED` table in store, three TTL platform settings, and a purge task next to the job workers. The cache is read only after the toolset check, so a hit is never served to a run whose toolset lacks the tool.

**Tech Stack:** Rust, rango-orm models and migrations, sqlx for the upsert, serde_json, chrono, sha2.

**Spec:** `docs/superpowers/specs/2026-11-12-precinct-components-design.md` section 7 (Caches) and section 12 step 2; detail rules in `docs/superpowers/specs/2026-11-10-brain-design.md` section 14.

## Global Constraints

- Caches are owned by precinct; component crates never touch them (`just deps-check` already enforces it).
- Storage is one `UNLOGGED` Postgres table, purged periodically; no new deployed component.
- Only read-tool results are cached, after redaction, size-capped (`RAW_MAX_CHARS` = 200 000). Secrets never enter it.
- Key: source, tool, normalised arguments, time window turned into absolute bucketed bounds.
- TTL by kind: closed window long (hours), window including now short (1-5 min), listings medium (about 1 h); platform-admin adjustable.
- The effective toolset is checked before the cache is read. A hit never bypasses it.
- The model is told the result came from the cache. A hit is not a source tool call for the budget.
- Volatile data appears only in the latest message; replay of old runs keeps working (step kinds, payload keys, toolset JSON stay readable).
- Before done: `just test`, `just lint`, `cargo fmt --all --check`, `just secrets`.

## Decisions taken here (deviations from the spec, to approve)

1. **Map stays in the turn's question message**, not in a fixed slot after the tools. It is already frozen per turn in the `question` step and replayed byte-identically, so the prefix is stable; moving it would change how stored runs replay. The casebook slot arrives with the casebook (step 4).
2. **TTL settings are platform-wide**, not per source. Per-source overrides wait for a source that needs them.
3. **Listing = tool name starting with `list`** and no time argument. Any other call without a time argument gets the short TTL, so a "current state" tool is never served stale for an hour.
4. **Out of this step:** the Platform → Quality hit-rate page and per-component ledger labels (they need the Quality page), explicit cache breakpoints (upstream in `llm-providers-connector`), and the forensics lab cache.
5. **The final budget call keeps the tool definitions** so its prefix hits; tool calls in that completion are ignored, never executed.

## Review Focus

1. A tool that returns live state without any time argument (e.g. `get_pods`) must not be served stale: short TTL. Test `untimed_call_is_open` (Task 2).
2. A source error or `isError` result must never be cached, or a transient outage is replayed to the next mission. Test `failed_call_is_not_cached` (Task 3).
3. Runs stored before this change have toolset entries without a `read` flag; they must run and never write the cache. Test `toolset_without_read_flag_is_not_cached` (Task 3).
4. A secret in a tool result must not reach the cache table. Assertion added to `secrets_in_tool_results_never_reach_the_model_or_the_store` (Task 3).
5. A cache store failure (table missing, DB error) must degrade to a normal call, never fail the run; covered by the "warn and treat as a miss" rule in Task 3 step 3 and checked in review, since faking a DB error in the integration fixture costs more than it proves.

---

### Task 1: Prefix stays byte-identical, including the final budget call

**Files:**
- Modify: `crates/precinct/src/run.rs` (`wrap_up`)
- Test: `crates/server/tests/detective.rs`

**Interfaces:**
- Consumes: existing `prompt::tools_json(&[ToolSpec]) -> Value`, fixture helpers `fx`, `open`, `follow_up`, `requests`.
- Produces: nothing new for later tasks.

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test]
async fn two_cases_of_one_team_send_the_same_prefix() {
    // One fixture, two cases opened by `open(&fx)`, each answered with `say("ok")`.
    // a = requests(&fx)[0], b = requests(&fx)[1]
    assert_eq!(a["tools"].to_string(), b["tools"].to_string());
    assert_eq!(a["messages"][0].to_string(), b["messages"][0].to_string()); // system message
}

#[tokio::test]
async fn final_budget_call_keeps_the_prefix() {
    // Same script as budget_stops_with_partial_conclusion.
    let sent = requests(&fx);
    assert_eq!(sent[1]["tools"].to_string(), sent[0]["tools"].to_string());
    let first = serde_json::to_string(&sent[0]["messages"]).unwrap();
    assert!(serde_json::to_string(&sent[1]["messages"]).unwrap()
        .starts_with(first.trim_end_matches(']')));
}

#[tokio::test]
async fn tool_calls_in_the_final_budget_call_are_not_run() {
    // Budget max_tool_calls = 1; script: one call, then a completion with a call AND text.
    // Expected: run budget_exhausted, conclusion = that text, fake MCP called exactly once,
    // exactly one tool_result step.
}
```

In `budget_stops_with_partial_conclusion`, replace the assertion that `sent[1]["tools"]` is empty with `assert_eq!(sent[1]["tools"], sent[0]["tools"]);`. The commit body states why: the final call now keeps the tools for the prompt cache, and `tool_calls_in_the_final_budget_call_are_not_run` takes over the guarantee that no tool runs.

- [ ] **Step 2: Run them, expect the two budget tests to fail**

Run: `cargo test -p basile-server --test detective budget`
Expected: FAIL on `tools` equality.

- [ ] **Step 3: In `wrap_up`, send `prompt::tools_json(&self.toolset)` instead of `json!([])`; ignore `completion.tool_calls` and use `completion.content` as today.**

- [ ] **Step 4: Run `cargo test -p basile-server --test detective`, expect PASS.**

- [ ] **Step 5: Commit** `fix: keep tool definitions in the final budget call so the prompt cache hits`

---

### Task 2: Cache key and window classification (pure)

**Files:**
- Create: `crates/precinct/src/cache.rs` (declare `pub mod cache;` in `lib.rs`)

**Interfaces:**
- Produces:
  - `pub enum Window { Closed, Open, Listing }`
  - `pub fn key(source: &str, tool: &str, args: &serde_json::Value, now: chrono::DateTime<Utc>) -> (String, Window)`: the key is the lowercase hex SHA-256 of the canonical JSON `{"a": <normalised args>, "s": source, "t": tool}`.
  - `pub fn ttl(window: Window, settings: &Settings) -> chrono::Duration`

Rules (constants in the file):
- Canonical JSON: object keys sorted recursively, built explicitly (do not rely on serde_json feature flags).
- Time arguments are top-level keys matched case-insensitively: `start`, `end`, `time`, `from`, `to`, `since`, `until`. End-like: `end`, `time`, `to`, `until`.
- Parsed values: an RFC 3339 string; an integer or numeric string (unix seconds if below 10^11, milliseconds otherwise); `now`; `now-<n><u>`, `-<n><u>` or `<n><u>` with `u` in `s m h d w`, resolved against `now`. Each instant is floored to `BUCKET` = 60 s and written back into the normalised args as an RFC 3339 string. An unparseable value stays raw in the key.
- `Closed` when an end-like argument exists, every time argument was absolute (no relative form, no `now`, none unparseable), and the latest instant is at least `SETTLE` = 300 s before `now`. `Listing` when there is no time argument and the tool name starts with `list` (case-insensitive). Otherwise `Open`.

- [ ] **Step 1: Write the failing unit tests** (in `cache.rs`, fixed `now` = `2026-11-12T10:03:27Z`):
  - `key_ignores_argument_order`: `{"a":1,"b":2}` and `{"b":2,"a":1}` give the same key.
  - `relative_windows_share_a_bucket`: `{"start":"now-15m"}` at 10:03:27 and at 10:03:50 give the same key, at 10:04:01 a different one; both `Open`.
  - `closed_window_is_closed`: `{"start":"2026-11-12T08:00:00Z","end":"2026-11-12T09:00:00Z"}` gives `Closed`; the same with `end` at 10:00:00Z (under 300 s ago) gives `Open`.
  - `start_only_is_open`: `{"start":"2026-11-12T08:00:00Z"}` gives `Open`.
  - `epoch_seconds_and_millis_agree`: `{"end":1700000000}` and `{"end":"1700000000000"}` give the same key.
  - `unparseable_time_stays_raw_and_open`: `{"start":"yesterday"}` gives `Open`, and its key differs from `{"start":"today"}`.
  - `untimed_call_is_open`: tool `get_pods`, `{}` gives `Open`; tool `list_indices`, `{}` gives `Listing`; tool `list_indices`, `{"since":"1h"}` gives `Open`.
  - `different_source_or_tool_changes_the_key`.
  - `ttl_reads_settings`: `ttl(Window::Closed, &Settings::default())` is 3 h.
- [ ] **Step 2: Run `cargo test -p basile-precinct cache`, expect FAIL (module missing).**
- [ ] **Step 3: Implement `key` and `ttl`, and add the settings** in `crates/domain/src/settings.rs`: `DEFS` grows to 10 with `d("source_cache_closed_seconds", 10_800, 600, 86_400)`, `d("source_cache_open_seconds", 120, 60, 300)` and `d("source_cache_listing_seconds", 3_600, 300, 21_600)`, plus the matching `u64` fields in `Settings`. Add labels and help in `web/src/i18n/en.ts` and `fr.ts` next to `digest_max_chars`.
- [ ] **Step 4: Run `cargo test -p basile-precinct cache && cargo test -p basile-domain`, expect PASS.**
- [ ] **Step 5: Commit** `feat: source-data cache key with bucketed time windows`

---

### Task 3: The cache in the tool path, its table and its purge

**Files:**
- Modify: `crates/store/src/models.rs`, plus a new migration from `just makemigrations` edited to `CREATE UNLOGGED TABLE`
- Create: `crates/store/src/source_cache.rs` (declare it in `lib.rs`)
- Modify: `crates/precinct/src/toolset.rs` (`ToolSpec`, `snapshot_toolset`), `crates/precinct/src/run.rs` (`handle_call`), `crates/precinct/src/prompt.rs` (`tool_result` rendering), `crates/precinct/src/worker.rs` (purge task)
- Modify: `SECURITY.md`, `ARCHITECTURE.md`
- Test: `crates/server/tests/detective.rs`, `crates/precinct/src/prompt.rs` tests

**Interfaces:**
- Consumes: `cache::key`, `cache::ttl`, `cache::Window` (Task 2).
- Produces:
  - Table `source_cache` with columns `key CHAR(64)` primary key, `source VARCHAR`, `tool VARCHAR`, `raw TEXT`, `raw_chars BIGINT`, `truncated BOOL`, `fetched_at TIMESTAMPTZ`, `expires_at TIMESTAMPTZ`, and an index on `expires_at`.
  - `pub struct Cached { pub raw: String, pub raw_chars: i64, pub truncated: bool, pub fetched_at: DateTime<Utc> }`
  - `pub async fn get(conn, key: &str) -> Result<Option<Cached>>`: returns unexpired rows only.
  - `pub async fn put(conn, key: &str, source: &str, tool: &str, c: &Cached, ttl: chrono::Duration) -> Result<()>`: an upsert with sqlx, in the style of `store/src/leads.rs`.
  - `pub async fn purge(conn) -> Result<u64>`
  - `pub async fn count_for_source(conn, source: &str) -> Result<i64>`: for tests.
  - `ToolSpec` gains `#[serde(default)] pub read: bool`, set by `snapshot_toolset` from the catalog row's category being `ToolCategory::Read`. Memory tools stay `false`.
  - The `tool_result` step payload gains `"cached_at": <RFC 3339>` on a hit.

- [ ] **Step 1: Write the failing integration tests** in `detective.rs`:
  - `source_cache_serves_a_second_case`: in one fixture, two cases both call `{src}__search` `{"q":"a"}`. Assert `mcp_calls` == 1. The second run's `used.tool_calls` is 0. Its `tool_result` step has `cached_at`. Its evidence `raw` equals the first one's. The second case's next model request contains `"Served from the source cache"`.
  - `cache_hit_after_permission_removal_is_refused`: case A fills the cache. Then turn the tool off for the team with `tool_policy::set_layer`, open case B, and script the same call. Assert a `rejected` step with reason `tool not available`, no evidence in B, and `mcp_calls` == 1.
  - `failed_call_is_not_cached`: a fixture whose tool returns `isError`. Assert `source_cache::count_for_source` == 0.
  - `toolset_without_read_flag_is_not_cached`: open a case, rewrite its run's `toolset` JSON without `read` (like `set_budget` does for the budget), and execute. The run succeeds and `count_for_source` == 0.
  - In `secrets_in_tool_results_never_reach_the_model_or_the_store`: assert the cached `raw` contains no secret, read via `source_cache::get`.
  - Unit test in `prompt.rs`, `cached_result_says_so`: a `tool_result` payload with `cached_at` renders `Served from the source cache, fetched at <cached_at>.\n<compact>`; without it, the rendering is unchanged.
- [ ] **Step 2: Run `just test`, expect these tests to FAIL.**
- [ ] **Step 3: Implement.** In `handle_call`, keep the toolset check, the budget check, argument parsing and the in-mission `repeat` lookup in their current order. Then, when `spec.read`:
  - call `cache::key` and look the key up;
  - on a hit, add the evidence row from the cached raw, with the digest rebuilt via `digest(&raw, truncated, ..)` and a fresh `raw_sha256`;
  - step `tool_result` with `cached_at`, without incrementing `used.tool_calls` and without calling `count_use`.

  After a successful, non-error source answer from a `read` tool, `put` the redacted, capped raw with `ttl(window, &self.settings)`. A `get` or `put` failure is logged as `tracing::warn!(run, source, "source cache unavailable")`, without the arguments, and the call goes on as a miss.

  In `worker::spawn`, when `workers > 0`, start one task that calls `source_cache::purge` every 600 s and warns on error.
- [ ] **Step 4: Run `just test`, expect PASS.** Then run `just lint` (it checks that the models match the migrations), `cargo fmt --all --check` and `just secrets`.
- [ ] **Step 5: Docs.** In `SECURITY.md`, add the claim "A cache hit never bypasses access control", pointing to `cache_hit_after_permission_removal_is_refused`, and "Secrets never enter the source cache", pointing to the secrets test. In `ARCHITECTURE.md`, add one line on the source cache in precinct.
- [ ] **Step 6: Commit** `feat: shared source-data cache for read tools, checked after the toolset`. In the body, name the vulnerability classes (access-control bypass through the cache, secret leakage into the cache) and their tests.
