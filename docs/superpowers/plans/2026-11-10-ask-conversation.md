# Ask as a conversation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Turn Ask into a multi-turn chat with a per-turn connector choice and a reusable right
rail (Connectors, Sources, Timeline).

**Architecture:** A conversation is a `case`, a turn is a `run`. The store gains follow-up runs
and a list of runs; the worker replays earlier runs as a byte-identical prefix so the
prompt cache keeps hitting; the API gains connector listing, follow-up and per-run streaming; the web replaces
`Case.tsx` with `Conversation.tsx` built on a generic `SideRail`.

**Tech Stack:** Rust (Axum 0.8, rango-orm + sqlx, Postgres), React 19, Tailwind 4,
`react-markdown`.

**Spec:** `docs/superpowers/specs/2026-11-10-ask-conversation-design.md`

## Global Constraints

- All repository text in English; UI strings in `web/src/i18n/en.ts` and `fr.ts`.
- No migration. No new Rust dependency. One new npm dependency: `react-markdown`, checked on the
  registry and taken at its current version, the check noted in the commit body.
- Authorization only through `policy::can` / `user.require`, on the loaded case's own team.
- The question text is never logged or audited.
- New error codes: `connector_not_allowed` (400), `run_in_progress` (409). New audit action:
  `CaseFollowUp` => `"case.follow_up"`.
- `QUESTION_MAX_CHARS` stays 4 000; `Budget::DEFAULT` per run.
- Palette and type from `web/src/index.css` only; no new colours.
- Gates before a task is done: `TEST_DATABASE_URL=postgres://dev:dev@127.0.0.1:5432/alert_sleuth_test just test && just lint && cargo fmt --all --check && just secrets && (cd web && npm run typecheck && npm run build)`.
- Commit trailers: `Assisted-by: Claude Code:<model>` and
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

- A follow-up after a cancelled or failed turn: the model request must still be valid (no
  orphan tool calls) and include that turn's question. Test in Task 2.
- Two follow-ups posted at once: exactly one run, the other 409. Test in Task 4.
- A connector list with an empty string, a huge list, or a duplicate: 400 or deduplicated, never a
  500. Test in Task 3.
- A conversation whose team lost the connector between turns: the follow-up with the old choice
  is refused with `connector_not_allowed`, not silently run with fewer tools. Test in Task 4.
- Reloading `/cases/{id}` while a follow-up runs: the page streams the latest run and shows
  earlier turns complete. Checked in Task 7's manual pass.

---

### Task 1: Store — follow-up runs and the list of runs

**Files:**
- Modify: `crates/store/src/cases.rs`
- Test: `crates/store/tests/store.rs`

**Interfaces:**
- Produces:
  - `cases::create(conn, team_id, question: &str, connectors: &[String], created_by, toolset, budget) -> Result<(Case, Run)>`
    (new `connectors` argument, written into the step-0 payload as `{"text", "connectors"}`).
  - `pub enum AddRun { Added(Run), Busy }`
  - `cases::add_run(conn: &mut PgConnection, case_id: Uuid, question: &str, connectors: &[String], toolset: Value, budget: Value) -> Result<AddRun>`:
    runs inside the caller's transaction (it does not open one, so Task 4 can enqueue and audit in
    the same one); `SELECT id FROM "case" WHERE id = $1 FOR UPDATE`; `Busy` when the latest run's
    status is not terminal (`RunStatus::parse(..).is_none_or(..)` from `alert_sleuth_domain::run`,
    an unknown status counts as busy); otherwise inserts the run (`queued`) and its step 0.
  - `cases::runs_for_case(conn, case_id) -> Result<Vec<Run>>`, ordered `created_at, id` ascending.

- [ ] **Step 1: Write failing tests** in `crates/store/tests/store.rs`:
  - `follow_up_run_is_refused_while_the_latest_run_is_active`: create a case (run queued);
    `add_run` returns `Busy`; set the run's status to `concluded`; `add_run` returns `Added`;
    `runs_for_case` returns 2 runs, the first one first; the new run's step 0 payload equals
    `{"text": "and now?", "connectors": ["grafana"]}`.
  - `concurrent_follow_ups_add_one_run`: with the first run `concluded`, two tasks via
    `tokio::join!`, each `begin` / `add_run` / `commit` on its own connection; exactly one
    `Added`, one `Busy`. (The other tests also wrap `add_run` in `begin` / `commit`.)
- [ ] **Step 2: Run** `TEST_DATABASE_URL=… cargo test -p alert-sleuth-store follow_up concurrent_follow_ups` — Expected: compile FAIL (`add_run` not found).
- [ ] **Step 3: Implement** the Produces block; update existing `create` callers (server and tests) to pass `&[]`.
- [ ] **Step 4: Run** the two tests and `cargo test -p alert-sleuth-store` — Expected: PASS.
- [ ] **Step 5: Commit** `Store follow-up runs with a row lock against concurrent turns`.

### Task 2: Worker — replay earlier turns, cache-friendly

**Files:**
- Modify: `crates/server/src/detective/prompt.rs`, `crates/server/src/detective/run.rs`
- Test: `prompt.rs` unit tests, `crates/server/tests/detective.rs`

**Interfaces:**
- Consumes: `cases::runs_for_case` (Task 1), `cases::steps_after`.
- Produces:
  - `prompt::messages` unchanged in signature; its `"question"` arm builds the content with
    `prompt::question_text(payload: &Value) -> String`: `text`, a blank line, then
    `Sources enabled for this turn: a, b.` (ids from `connectors`, in stored order) or, when
    `connectors` is empty or absent, `No source is enabled for this turn: if the question needs data from a system, say so and that sources can be enabled in the Connectors panel.`
    Absent `connectors` (runs stored before this change) behaves as empty.
  - `prompt::close_orphans(messages: Vec<Value>) -> Vec<Value>`: after each assistant message
    with `tool_calls`, inserts `{"role":"tool","tool_call_id":id,"content":"Not run: the turn ended before this call."}`
    for every call id with no `tool` message before the next non-tool message. Applied to the
    earlier runs only; the current run's pending calls are still handled by `pending_calls`.
  - `prompt::SYSTEM` stays the single system prompt for every call; no variant.
  - `Ctx` gains `history: Vec<Value>`, built once in `execute`: for every run of the case created
    before the current one, `close_orphans(messages(steps, compact))`, concatenated oldest first.
    `ask` and `wrap_up` send `history ++ messages(current steps)`. An empty toolset sends
    `json!([])` as tools.
  - Budget: `used.tokens += prompt_tokens - min(cached_tokens, prompt_tokens) + completion_tokens`.

- [ ] **Step 1: Write failing unit tests** in `prompt.rs`:
  - `question_names_the_enabled_sources`: `question_text(&json!({"text":"q","connectors":["grafana","loki"]}))`
    `== "q\n\nSources enabled for this turn: grafana, loki."`; with `[]` and with no key, it ends
    with `"No source is enabled for this turn: …Connectors panel."` (full sentence).
  - `orphan_tool_calls_are_closed`: assistant with calls `a`, `b`, then a tool message for `a`,
    then a user message → output has a tool message for `b` with the exact "Not run" text, placed
    before the user message; a fully answered sequence is returned unchanged.
  - `turn_one_is_a_prefix_of_turn_two`: steps of turn 1 (question, assistant with call, tool_result,
    assistant answer) and turn 2 (question). `serde_json::to_string` of turn 1's request messages
    (all steps but the final answer) is a byte prefix of the serialized turn-2 request
    `close_orphans(messages(turn1)) ++ messages(turn2)`.
- [ ] **Step 2: Write failing worker tests** in `tests/detective.rs` (no HTTP, like the existing ones):
  - `follow_up_replays_the_previous_turn`: turn 1 (connectors `["fake"]`) calls a tool then
    answers; `add_run` turn 2 with connectors `[]` and toolset `[]`; execute. Turn 2's request:
    system equals turn 1's system byte for byte; messages start with turn 1's final request
    messages followed by turn 1's answer; the last user message ends with `"No source is enabled for this turn"`…;
    `tools` empty or absent.
  - `follow_up_after_a_cancelled_turn_is_a_valid_request`: turn 1 cancelled after an assistant
    tool call; every `tool_calls` id in turn 2's request has a `tool` message.
  - `cached_tokens_do_not_count_against_the_budget`: scripted LLM reports `prompt_tokens: 1000,
    cached_tokens: 900, completion_tokens: 10`; after one call `used.tokens == 110`.
- [ ] **Step 3: Run** `cargo test -p alert-sleuth-server prompt:: follow_up cached_tokens` — Expected: FAIL.
- [ ] **Step 4: Implement** the Produces block.
- [ ] **Step 5: Run** the tests and `cargo test -p alert-sleuth-server --test detective` — Expected: PASS
  (an existing test asserting the question message equals the raw text is updated to
  `question_text`; say so in the commit).
- [ ] **Step 6: Commit** `Replay earlier turns as a cacheable prefix and count only uncached tokens`.

### Task 3: API — available connectors and the connector choice on open

**Files:**
- Modify: `crates/server/src/detective/mod.rs` (`snapshot_toolset`), `crates/server/src/detective/api.rs`, `crates/server/src/error.rs`, a team route (put `GET /api/teams/{team_id}/connectors` in `detective/api.rs` `routes()`)
- Test: `crates/server/tests/cases.rs`, `crates/server/tests/detective.rs` (update `open` helper)

**Interfaces:**
- Produces:
  - `detective::available_connectors(state, team_id) -> anyhow::Result<Vec<(String, String)>>` (id, name), the servers with a team layer and a non-empty effective set, without calling the servers; sorted by name.
  - `detective::snapshot_toolset(state, team_id, connectors: &[String]) -> anyhow::Result<Vec<ToolSpec>>`: only servers whose id is in `connectors`.
  - `fn checked_connectors(available: &[(String, String)], asked: Vec<String>, configured: usize) -> ApiResult<Vec<String>>` in `api.rs` (`configured = state.mcp.len()`): rejects with `BadRequest("connector_not_allowed")` when `asked.len() > configured` or any id is not available; returns the sorted, deduplicated list.
  - `OpenBody` gains `#[serde(default)] connectors: Vec<String>`.
  - `GET /api/teams/{team_id}/connectors` → `[{ "id", "name" }]`, requires `Action::RunTool` on the team.
  - `ApiError` doc list: `connector_not_allowed`, `run_in_progress`.

- [ ] **Step 1: Write failing tests** in `tests/cases.rs` (fake MCP + scripted LLM, as existing tests):
  - `connectors_list_only_usable_sources`: team with a layer on source `fake` and none on a second
    configured source → `[{"id":"fake","name":…}]`; a viewer of the team → 403.
  - `opening_with_an_unknown_connector_is_refused`: `connectors: ["nope"]` → 400
    `connector_not_allowed`, and no case row exists. Same with `[""]` and with a list longer than
    the configured servers.
  - `opening_without_connectors_sends_no_tools`: open with no `connectors`; once concluded, the
    recorded LLM request's tools are empty or absent and no `tools/call` reached the fake MCP.
  - `duplicate_connectors_are_deduplicated`: `["fake","fake"]` → 200; step 0 `connectors == ["fake"]`.
- [ ] **Step 2: Run** `cargo test -p alert-sleuth-server --test cases connectors opening duplicate` — Expected: FAIL.
- [ ] **Step 3: Implement** the Produces block; existing tests that open cases with tools pass `connectors: ["<source>"]`.
- [ ] **Step 4: Run** `cargo test -p alert-sleuth-server` — Expected: PASS.
- [ ] **Step 5: Commit** `Let the user pick the connectors of a turn, re-checked on the server` (body names broken access control and excessive agency, and the tests above).

### Task 4: API — follow-up, detail with all runs, stream per run

**Files:**
- Modify: `crates/server/src/detective/api.rs`, `crates/store/src/audit.rs`
- Test: `crates/server/tests/cases.rs`

**Interfaces:**
- Consumes: `cases::add_run`, `AddRun`, `cases::runs_for_case` (Task 1); `available_connectors`, `snapshot_toolset`, `checked_connectors` (Task 3).
- Produces:
  - `POST /api/cases/{id}/runs { question, connectors }` → `{ "run_id" }`; 404 unknown case;
    `RunTool` on the case's team; question and connectors validated; `AddRun::Busy` →
    `Conflict("run_in_progress")`; `add_run`, `jobs::enqueue` and the `AuditAction::CaseFollowUp`
    row in one transaction.
  - `GET /api/cases/{id}` → `{ case, runs: [{ id, status, used, budget, conclusion, unsupported_citations, created_at, steps }], evidence: [{ …, run_id }] }`.
  - `visible_keys("question") == ["text", "connectors"]`.
  - `GET /api/cases/{id}/events?run=<uuid>`: 404 when the run is not of this case; latest run without `run`.

- [ ] **Step 1: Write failing tests** in `tests/cases.rs`:
  - `follow_up_runs_a_second_turn`: open, wait for conclusion, follow up with `"and the errors?"`;
    detail returns 2 runs in order, the second with step 0 text `"and the errors?"`; the second
    LLM request contains turn 1's question and answer.
  - `follow_up_while_a_turn_runs_is_refused`: follow up before turn 1 ends → 409
    `run_in_progress`; `runs_for_case` length 1.
  - `follow_up_on_another_teams_case_is_forbidden`: member of team B on team A's case → 403 and an
    audit row with outcome denied.
  - `follow_up_with_a_connector_the_team_lost`: open with `["fake"]`, conclude, remove the team's
    layer for `fake`, follow up with `["fake"]` → 400 `connector_not_allowed`.
  - `events_for_a_run_of_another_case_is_not_found`: `?run=<run of case B>` on case A → 404.
- [ ] **Step 2: Run** `cargo test -p alert-sleuth-server --test cases follow_up events_for` — Expected: FAIL.
- [ ] **Step 3: Implement** the Produces block.
- [ ] **Step 4: Run** the gates — Expected: PASS.
- [ ] **Step 5: Commit** `Follow-up turns on a conversation` (body names the race and object-level authorization defences and their tests).

### Task 5: Web — the reusable SideRail

**Files:**
- Create: `web/src/SideRail.tsx`

**Interfaces:**
- Produces:
  - `export type RailTab = { id: string; label: string; icon: ReactNode; content: ReactNode; badge?: number }`
  - `export function SideRail(props: { tabs: RailTab[]; open: string | null; onOpenChange: (id: string | null) => void; children: ReactNode })`:
    lays out `children` (the page) on the left, then the panel (when `open`), then the rail on the
    right edge. Panel header: tab icon, label, close button (`aria-label` from i18n `rail.close`).
    Active tab: `border-l-2 border-signal bg-signal/10 text-signal`; others `text-drift`.
    Rail: `role="tablist" aria-orientation="vertical"`, Up/Down arrows move focus, Enter/Space
    toggles; panel: `role="tabpanel"`, Escape closes and focuses the tab. Panel width `w-96`;
    below `lg` the panel is `absolute` over the page.
  - `export function RailSection(props: { title: string; count?: number; defaultOpen?: boolean; children: ReactNode })`: a `<details>` with a styled `<summary>`.

- [ ] **Step 1: Implement** the Produces block (no web test runner; verified by typecheck, build and Task 7's manual pass).
- [ ] **Step 2: Run** `cd web && npm run typecheck && npm run build` — Expected: PASS.
- [ ] **Step 3: Commit** `Add SideRail, the platform's side panel component`.

### Task 6: Web — markdown answers

**Files:**
- Create: `web/src/Answer.tsx`
- Modify: `web/package.json`, `web/package-lock.json`

**Interfaces:**
- Produces: `export function Answer(props: { text: string; sourceNumber: (evidenceId: number) => number | undefined; unsupported: number[]; onCite: (evidenceId: number) => void })`.
  Before rendering, `[E-<id>]` tokens become markdown links `[n](#E-<id>)` (or `⚠E-<id>` plain
  text when `id` is in `unsupported` or has no number); the `a` renderer turns `#E-` hrefs into a
  button calling `onCite`, and every other link into `<a target="_blank" rel="noopener noreferrer">`.
  `react-markdown` with `skipHtml` and `disallowedElements={["img"]}`, no `rehype-raw`.

- [ ] **Step 1: Check the registry**: `npm view react-markdown version name repository.url` — note the output for the commit body; `npm install react-markdown@<that version>`.
- [ ] **Step 2: Implement** the Produces block.
- [ ] **Step 3: Run** `npm run typecheck && npm run build` — Expected: PASS.
- [ ] **Step 4: Commit** `Render answers as markdown without raw HTML or images` (body: registry check; XSS and image exfiltration, no web test runner, manual check in Task 7).

### Task 7: Web — the conversation page

**Files:**
- Create: `web/src/Conversation.tsx`
- Modify: `web/src/api.ts`, `web/src/App.tsx`, `web/src/i18n/en.ts`, `web/src/i18n/fr.ts`
- Delete: `web/src/Case.tsx`, `web/src/Ask.tsx`

**Interfaces:**
- Consumes: Task 3 and 4 endpoints; `SideRail`, `RailSection` (Task 5); `Answer` (Task 6).
- Produces:
  - `api.ts`: `fetchConnectors(teamId)`, `openCase(csrf, teamId, question, connectors)`,
    `followUp(csrf, caseId, question, connectors)`, types `CaseDetail { case; runs: RunDetail[]; evidence: EvidenceView[] }`.
  - `export default function Conversation(props: { me: Me; id: string | null; onOpen: (path: string) => void })`;
    `App.tsx` renders it for `/ask` (`id = null`) and `/cases/{id}`.

- [ ] **Step 1: Implement** per spec §7: thread, collapsible turn details, live progress via
  `EventSource` on `/api/cases/{id}/events?run=<latest run id>` (reuse `Case.tsx`'s
  latest-fetch-wins and resume logic), Stop calls `cancelCase`, composer disabled while the latest
  run is not terminal; rail tabs Connectors (switches; default all off on `/ask`, previous turn's
  `connectors` on a follow-up; empty state with link to `/mcp-tools` for team admins), Sources
  (grouped by run, numbered in evidence order, "View raw" via `GET /api/evidence/{id}`), Timeline
  (derived from steps: question + connectors, tool calls, errors and rejections, answer, cancel or
  failure). Default open tab: `connectors` on `/ask`, none on a case. Citations open `sources`
  and scroll to the item. Errors `connector_not_allowed` and `run_in_progress` translated.
- [ ] **Step 2: Run** `npm run typecheck && npm run build` — Expected: PASS.
- [ ] **Step 3: Manual pass** (the user runs `just dev`; drive it with the browser tool at
  `http://localhost:5180`): ask "as-tu accès à Grafana ?" with no connector → answer says no
  source is enabled; enable Grafana, follow up → a tool call appears, a citation opens its source;
  an answer containing `<img src=x onerror=alert(1)>` and `![x](http://example.com/x.png)` (send it
  via the scripted model or ask the model to echo it) shows text, fetches nothing; reload during a
  turn → stream resumes. Record the result in the ledger.
- [ ] **Step 4: Run** all gates — Expected: PASS.
- [ ] **Step 5: Commit** `Ask becomes a conversation with Connectors, Sources and Timeline panels`.
