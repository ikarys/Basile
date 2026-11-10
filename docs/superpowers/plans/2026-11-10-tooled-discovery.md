# Tooled discovery Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** a discovery run on a 400-index Elasticsearch estate sees every index name, reasons per
pattern, and fits its budget.

**Architecture:** the digest learns to skip a short prose preamble and to fold dated names into
patterns (pure, `forensics`); `evidence_search` reuses the preamble fallback; a new internal
tool `fan_out` runs several MCP calls of one tool for one model decision, through the same path
as a direct call; prompt rules teach the method.

**Tech Stack:** Rust (serde_json, futures-util, tokio), Postgres via the existing store.

**Spec:** `docs/superpowers/specs/2026-11-10-tooled-discovery-design.md`

## Global Constraints

- No new dependency (`futures-util` 0.3 is already a server dependency).
- Pure functions in `forensics` and `domain`; IO stays in `server`.
- The digest header is generated, never copied from `raw`; the preamble is never echoed.
- `fan_out` sub-calls take the direct-call path: allowlist (run toolset), timeout, `scrub` +
  `redact`, `RAW_MAX_CHARS` cap, one evidence row with its digest, map counters.
- At most 4 concurrent sub-calls per run (constant, not a setting).
- Settings: `fan_out_max_calls` default 10, range 2..=25; `run_max_mcp_calls` default 60, range
  1..=500; `discovery_max_mcp_calls` default 300, range 1..=1000.
- Prompt constants stay byte-stable (no per-run interpolation).
- Before done: `just test`, `just lint`, `cargo fmt --all --check`, `just secrets`.
- Work on branch `feat/tooled-discovery`, never on `main`.

## Review Focus

- A `run.budget` / `run.used` JSON row written before this change (no `max_mcp_calls` /
  `mcp_calls` keys) must still load: `#[serde(default)]` on both fields; test in Task 4.
- A `list_indices` result whose JSON is itself cut by the 200 000-char raw cap (`truncated`):
  digest keeps the text shape, never panics; covered by the existing truncated path, assert in
  Task 1.
- A preamble with a `[` inside prose (`Found [395] indices:`) must not be taken as the JSON
  start when the rest does not parse to the end; test in Task 1.
- `fan_out` with `calls: []` or a non-object item: refused with a reason, no MCP call; Task 5.
- A `fan_out` repeated by the model with the same arguments makes new calls (no dedup across
  sub-calls in v1); acceptable, the MCP cap bounds it. No test, noted here.

---

### Task 1: Preamble fallback in the digest

**Files:**
- Modify: `crates/forensics/src/digest.rs` (`parse`, `json_shape`, header via `Ctx`)
- Modify: `crates/forensics/src/lib.rs` (re-export)

**Interfaces:**
- Produces: `pub fn json_body(raw: &str) -> Option<(&str, usize)>` in `digest.rs`, re-exported
  from the crate root: the JSON part of `raw` and the preamble length in chars. Returns
  `Some((raw, 0))` when `raw.trim()` parses as JSON; else the suffix starting at the first line
  that starts (after leading whitespace) with `[` or `{`, if that suffix parses as one JSON
  value and the lines before it total ≤ `PREAMBLE_MAX_CHARS = 200` chars; else `None`. One
  parse attempt on a suffix, no scan for later candidates.

- [ ] **Step 1: tests** (in `digest.rs` tests)
  - `preamble_then_array_is_shaped`: `raw = "Found 395 indices:\n" + json array of 395 objects
    {"index": "logs-svc<i%28>-2026.11.<i%14>", "docs.count": "20"}`; `digest(raw, false, 1500)`
    starts with `[digest]`, contains `records`, contains `after a 18-char preamble`, does not
    contain `Found 395`.
  - `long_preamble_is_not_shaped`: preamble of 201 chars → header does not contain `records`.
  - `bracket_in_prose_is_not_json`: `"Found [3] indices:\n[1,2"` → `json_body` returns `None`.
  - `truncated_preamble_result_keeps_text_shape`: same raw as the first test with
    `truncated = true` → no `records` in the output.
  - `json_body` unit cases: whole JSON → `Some((raw, 0))`; preamble + `{...}` → offset = chars
    of the preamble lines including their newlines.
- [ ] **Step 2:** `cargo test -p alert-sleuth-forensics preamble` → FAIL (`json_body` missing).
- [ ] **Step 3:** implement `json_body`; `json_shape` calls it, parses the body, and passes the
  preamble length to the header: `Ctx` gains `preamble: usize`; `assemble` appends
  `, after a <k>-char preamble` to the header when `k > 0`. NDJSON (`Parsed::Lines`) is tried
  only on the whole `raw`, as today.
- [ ] **Step 4:** `cargo test -p alert-sleuth-forensics` → PASS (all, old digest tests included).
- [ ] **Step 5:** commit `forensics: digest skips a short prose preamble before JSON`.

### Task 2: Name patterns in the records digest

**Files:** Modify `crates/forensics/src/digest.rs` (`records`).

**Interfaces:** none outside the module.

- [ ] **Step 1: tests**
  - `dated_names_fold_into_patterns`: 392 records whose `index` is
    `<fam>-<svc>-<date>` (5 families × 28 services × 14 dates, date formats `2026.11.<d>`,
    `2026-11-<d>`, `202611<d>`) plus 3 undated names; digest at 1500 chars contains
    `index: 395 values, ` and `patterns: ` and a pattern like `logs-checkout-<n>.<n>.<n> ×14`.
  - `identifiers_show_no_patterns`: 50 records with `id` = random hex (letters present, so
    patterns ≈ values) → no `patterns:` in the output.
  - `patterns_ordered_by_count_then_name` and `patterns_cut_with_more_suffix`: at a small
    budget (400 chars) the line ends with `<k> more patterns`, and the first pattern listed has
    the highest count (ties broken by name).
- [ ] **Step 2:** `cargo test -p alert-sleuth-forensics patterns` → FAIL.
- [ ] **Step 3:** in `records`, keep a second per-field map `pattern -> count` (pattern =
  every run of ASCII digits replaced by `<n>`) for string values, alongside the capped value
  map; do not drop it at 10 distinct values. When the value map was dropped (> 10 distinct) and
  `patterns.len() * 2 <= distinct_values`, the field line becomes
  `<field> string: <v> values, <p> patterns: <pat> ×<c>, …` sorted by count desc then pattern,
  cut to half the digest budget with `<k> more patterns`. Count distinct values with a
  `HashSet<&str>` (linear, no cap: input is already ≤ `RAW_MAX_CHARS`).
- [ ] **Step 4:** `cargo test -p alert-sleuth-forensics` → PASS. Then run the probe:
  `cd /home/tony/.claude/jobs/8c26b579/tmp/dprobe && CARGO_TARGET_DIR=/home/tony/workspace/alert-sleuth/target cargo run -q -- ../li_joined.txt`
  → output shows `after a 18-char preamble` and `395 values`.
- [ ] **Step 5:** commit `forensics: records digest folds dated names into patterns`.

### Task 3: `evidence_search` uses the fallback

**Files:** Modify `crates/server/src/detective/run.rs` (`search_page`, ~881; unit tests ~1036).

**Interfaces:** Consumes `alert_sleuth_forensics::json_body`.

- [ ] **Step 1: test** `search_page_pretty_prints_after_a_preamble`: raw =
  `"Found 3 indices:\n[{\"index\":\"a\"},{\"index\":\"b\"},{\"index\":\"c\"}]"`, query `"\"index\""`
  → 3 matching lines; the header line never contains `Found`.
- [ ] **Step 2:** `cargo test -p alert-sleuth-server search_page` → FAIL (1 match).
- [ ] **Step 3:** pretty-print `json_body(raw)`'s body when it parses to an object or array;
  the preamble is dropped from the searched text (it is in the raw evidence anyway).
- [ ] **Step 4:** same command → PASS.
- [ ] **Step 5:** commit `server: evidence_search pretty-prints JSON after a preamble`.

### Task 4: MCP-call cap and `fan_out` settings

**Files:**
- Modify: `crates/domain/src/run.rs` (`Budget`, `Used`)
- Modify: `crates/domain/src/settings.rs` (`DEFS`, struct fields, `budget()`,
  `discovery_budget()`)
- Modify: any `Budget { .. }` literal the compiler flags (server tests, `Budget::DEFAULT`)

**Interfaces:**
- Produces: `Budget.max_mcp_calls: u32` and `Used.mcp_calls: u32`, both `#[serde(default)]`;
  `Budget::DEFAULT.max_mcp_calls = 60`. `exhausted()` is unchanged (the MCP cap refuses MCP
  calls, it does not end the run). `Settings.fan_out_max_calls: u32`,
  `Settings.run_max_mcp_calls: u32`, `Settings.discovery_max_mcp_calls: u32`; `budget()` sets
  `max_mcp_calls: run_max_mcp_calls`, `discovery_budget()` sets `discovery_max_mcp_calls`.
  Setting keys are the field names; ranges and defaults from Global Constraints.

- [ ] **Step 1: tests**: `budget_without_mcp_keys_deserializes`: `{"max_steps":30,
  "max_tool_calls":20,"max_tokens":200000,"max_seconds":600}` → `max_mcp_calls == 60`
  (`#[serde(default = "default_mcp_calls")]`; 0 would block every MCP call of a resumed run),
  and `Used` without `mcp_calls` → 0; settings tests for the three keys: default, below and
  above range refused (follow the existing tests for `discovery_max_tool_calls`).
- [ ] **Step 2:** `cargo test -p alert-sleuth-domain` → FAIL.
- [ ] **Step 3:** implement; update `DEFS` (now 11 entries) and whatever counts it.
- [ ] **Step 4:** `cargo test --workspace` → PASS (settings API tests may list the keys: update
  them).
- [ ] **Step 5:** commit `domain: MCP-call cap per run and fan_out size setting`.

### Task 5: `fan_out`

**Files:**
- Modify: `crates/server/src/detective/mod.rs` (declare the tool in `memory_tools`, both kits)
- Modify: `crates/server/src/detective/run.rs` (`handle_call` split, `fan_out`)
- Test: `crates/server/tests/detective.rs`

**Interfaces:**
- Consumes: `Budget.max_mcp_calls`, `Used.mcp_calls`, `Settings.fan_out_max_calls`,
  `Settings.search_max_chars`.
- Produces: tool `fan_out` with schema `{tool: string, calls: array of object, minItems 1,
  maxItems 25}` (the run checks the setting; 25 is the setting's ceiling). Description: "Call
  one tool of a source several times in one step, one argument object per call. Each call
  becomes its own evidence. Use it when the same tool applies to several patterns."

Refactor first, behaviour unchanged: extract from `handle_call` the part after the repeat
check into `async fn call_mcp(&self, spec: &ToolSpec, arguments: Value) -> Result<i64,
&'static str>` (call, `count_use`, `scrub`/`redact`, cap, `add_evidence`; returns the evidence
id or the model-facing message `"timed out" | "source unavailable" | "tool failed"`).
`handle_call` increments `used.tool_calls` and `used.mcp_calls`, then calls it. Direct MCP calls
are also refused with `"budget reached"` when `used.mcp_calls >= budget.max_mcp_calls`.

`fan_out` is intercepted in `handle_call` before `handle_memory` (it needs the toolset and the
MCP servers), counts 1 tool call, and writes one `memory` step (`call_id`, `name`, `text`).
Ruling vs spec section 5 ("one `tool_call` / `tool_result` step"): the existing `memory` kind
already carries text to the model, the API and the Timeline, so no new step kind is added; the
evidence rows are still written per sub-call.

Refusals (text sent to the model, nothing called): `tool` not in the run's toolset or internal
(empty `source`, which covers `fan_out` and every memory tool); `calls` empty, over
`fan_out_max_calls`, or holding a non-object; `used.mcp_calls + calls.len() >
budget.max_mcp_calls` → `"MCP call budget: <r> calls left"`.

Execution: `futures_util::stream::iter(calls).map(|a| self.call_mcp(&spec, a)).buffered(4)`,
results in input order; `used.mcp_calls += calls.len()` before starting.

Result text: `[fan_out] <tool>: <n> calls, <ok> ok, <failed> failed.` then per call
`E-<id> <args>` or `failed <args>: <message>`, args = compact JSON cut at 120 chars, then the
evidence's digest cut to `search_max_chars / n` chars.

- [ ] **Step 1: tests** (fake LLM script calls `fan_out` once, then concludes):
  - `fan_out_makes_one_call_per_item`: 3 calls → fake MCP counter 3, 3 evidence rows, run
    `used.tool_calls == 1`, `used.mcp_calls == 3`, memory step text starts with
    `[fan_out] fake__search: 3 calls, 3 ok, 0 failed.`
  - `fan_out_reports_a_failed_call_and_keeps_the_others`: fake MCP returns `isError` for one
    argument (extend `start_fake_mcp_with` only if needed, via the `on_call` hook or a scripted
    error result) → `2 ok, 1 failed`, 2 evidence rows.
  - `fan_out_over_the_mcp_cap_is_refused_without_calls`: budget `max_mcp_calls = 2`, 3 calls →
    counter 0, text contains `2 calls left`.
  - `fan_out_refuses_internal_and_unknown_tools`: `tool = "fan_out"`, `"memory_propose"`,
    `"other__x"` → 0 MCP calls, three refusals.
  - `fan_out_refuses_empty_and_oversized_calls`: `[]`, 11 items with the default setting,
    `[1]` → refused, 0 calls.
  - `fan_out_runs_at_most_four_at_once`: 10 calls, `on_call` hook increments an in-flight
    counter, sleeps 50 ms, records the max, decrements → max ≤ 4 and > 1.
  - Existing tests that assert the tool list or prompt tools (grep `memory_search` in
    `crates/server/tests`) gain `fan_out`.
- [ ] **Step 2:** `cargo test -p alert-sleuth-server --test detective fan_out` → FAIL.
- [ ] **Step 3:** refactor `call_mcp` and run the whole detective suite (must stay green), then
  implement `fan_out`.
- [ ] **Step 4:** `cargo test -p alert-sleuth-server` → PASS.
- [ ] **Step 5:** commit `server: fan_out runs bounded MCP calls for one model decision`.

### Task 6: Prompt rules, docs, security claims

**Files:**
- Modify: `crates/server/src/detective/prompt.rs` (`SYSTEM`, `DISCOVERY_SYSTEM`, prompt test
  ~242)
- Modify: `SECURITY.md` (four rows of spec section 7, each naming its Task 5 test)
- Modify: `README.md` (deploy section: read-only Elasticsearch, spec section 6)

- [ ] **Step 1: test**: the prompt test asserts `DISCOVERY_SYSTEM` contains
  `differ only by a date or a number` and `fan_out`, and `SYSTEM` contains `never \`*\``.
- [ ] **Step 2:** `cargo test -p alert-sleuth-server prompt` → FAIL.
- [ ] **Step 3:** add the rules of spec section 3 verbatim in meaning, one bullet each, before
  the `[digest]` bullet; SECURITY.md and README text.
- [ ] **Step 4:** `just test && just lint && cargo fmt --all --check && just secrets` → all pass.
- [ ] **Step 5:** commit `detective: discovery method and Ask query rules in the prompts`.

### Task 7: Measure on the sim

Needs the user's consent to start the app (`just sim-up`, server, discovery run through the UI
or API).

- [ ] Run one discovery on the ES sim; read `run.used` and the steps from the DB
  (`docker exec -i devpg psql -U dev -d alert_sleuth`).
- [ ] Write the numbers next to the baseline in spec section 1 (tool calls, MCP calls, tokens,
  seconds, families and fields recorded); commit `docs: tooled discovery measured after`.
