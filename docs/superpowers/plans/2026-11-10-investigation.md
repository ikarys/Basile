# Investigation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The Ask agent opens leads, links evidence for and against, and decides them; code computes
each lead's confidence and the ambiguity; humans reject evidence, dismiss or add leads, and close
the case; the Leads panel shows it all.

**Architecture:** `domain::investigation` holds the pure parts (enums, field checks, `assess`,
status transitions, turn-message rendering); `policy::can` gains `CloseCase` on `Scope::Case`.
`store::leads` and two functions in `store::cases` persist them (one migration). On the server,
`detective/leads.rs` owns the three lead tools, the turn-message section and the human endpoints;
`run.rs` dispatches the tools next to the memory tools. The leads section is rendered when a
follow-up run is created and frozen in the question step's payload (`"leads"`, next to `"map"`),
so earlier turns replay byte-identical.

**Tech Stack:** Rust (Axum 0.8, rango-orm + sqlx, Postgres), React 19, Tailwind 4.

**Spec:** `docs/superpowers/specs/2026-11-10-investigation-design.md`

## Global Constraints

- All repository text in English; UI strings in `web/src/i18n/en.ts` and `fr.ts`.
- One hand-written migration, `0010_investigation.sql`; `models.rs` and
  `crates/store/migrations/snapshot.json` agree with it (`rango makemigrations --check` passes).
- No new crate dependency.
- Values, verbatim: title 1..=200 chars, reason 1..=500 chars, no control character in either; at
  most 20 leads per case (agent and human together), at most 50 links per lead; points weak 1,
  moderate 2, strong 3; `high` = net ≥ 5 and ≥ 2 distinct sources and no strong against;
  `medium` = net ≥ 3; ambiguous = two best non-refuted, non-dismissed leads with the same level
  and |net difference| ≤ 1.
- Enums, verbatim: lead status `open|supported|refuted|dismissed`; origin `agent|human`; stance
  `for|against`; strength `weak|moderate|strong`; level `hypothesis|low|medium|high`; admission
  `admitted|rejected`; case status `open|solved|unsolved|cold`.
- Titles and reasons go through `forensics::redact` before storage; audit details carry ids and
  statuses only, never titles or reasons.
- Authorization only through `user.require` / `policy::can`.
- Audit actions (dotted like the others): `LeadAdded` "lead.added", `LeadDismissed`
  "lead.dismissed", `EvidenceRejected` "evidence.rejected", `EvidenceRestored`
  "evidence.restored", `CaseStatusChanged` "case.status_changed".
- Prompt cache: a case without leads and without rejected evidence produces the same turn message
  as today, byte for byte; earlier turns are never re-rendered.
- Gates before a task is done: `TEST_DATABASE_URL=postgres://dev:dev@127.0.0.1:5432/alert_sleuth_test just test && just lint && cargo fmt --all --check && just secrets && (cd crates/store && rango makemigrations --check) && (cd web && npm run typecheck && npm run build)`.
- Commit trailers: `Assisted-by: Claude Code:<model>` and
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

- A human dismisses a lead while a run is going; the agent then calls `lead_link` or `lead_set` on
  it: refused, because the tools read the lead from the database on every call. Test in Task 3.
- `lead_open` with the title of a dismissed lead, in a different letter case and with padding (`"  node PRESSURE "`):
  refused. Test in Task 3.
- Evidence rejected then restored: the lead's level goes down then back. Test in Task 4.
- Close as solved, then reopen: `retained_lead_id`, `closed_by`, `closed_at` are cleared and a new
  turn is accepted. Test in Task 4.
- A follow-up turn sent while another user closes the case: either the run is created and then
  cancelled by the close, or the turn gets 409 `case_closed`; never a run on a closed case. The
  status check happens inside `add_run`'s `FOR UPDATE`. Test in Task 4.

---

### Task 1: Domain — investigation rules and `CloseCase`

**Files:**
- Create: `crates/domain/src/investigation.rs`
- Modify: `crates/domain/src/lib.rs` (`pub mod investigation;`), `crates/domain/src/policy.rs`
- Test: unit tests in both files

**Interfaces:**
- Produces (`domain::investigation`):
  - Enums `LeadStatus`, `Origin`, `Stance`, `Strength`, `Level`, `CaseStatus`, each
    `Copy + Eq + Debug` with `parse(&str) -> Option<Self>` and `as_str(self) -> &'static str`
    (strings in Global Constraints). `Level` derives `Ord` with `Hypothesis < Low < Medium < High`.
    `CaseStatus::is_closed(self) -> bool`.
  - `pub const MAX_LEADS: usize = 20; pub const MAX_LINKS: usize = 50;`
  - `pub fn check_title(raw: &str) -> Result<String, &'static str>` and
    `pub fn check_reason(raw: &str) -> Result<String, &'static str>`: trim, then length and
    control-character checks; the error is the refusal sentence sent to the model.
  - `pub struct LinkFact { pub lead_id: i64, pub evidence_id: i64, pub stance: Stance, pub strength: Strength }`
  - `pub struct EvidenceFact { pub id: i64, pub admitted: bool, pub source: String }`
  - `pub struct LeadFact { pub id: i64, pub status: LeadStatus }`
  - `pub struct Score { pub level: Level, pub net: i64 }`
  - `pub struct Assessment { pub scores: BTreeMap<i64, Score>, pub ambiguous: Option<(i64, i64)> }`
  - `pub fn assess(leads: &[LeadFact], links: &[LinkFact], evidence: &[EvidenceFact]) -> Assessment`
    (spec section 4; ambiguous pair ordered as best, second; best order = level, net, lowest id).
  - `pub fn can_transition(from: CaseStatus, to: CaseStatus) -> bool` (spec section 7: open →
    solved|unsolved|cold, solved|unsolved → cold, closed → open; nothing else, no self-transition).
  - `pub struct LeadLine { pub id: i64, pub title: String, pub status: LeadStatus, pub origin: Origin, pub reason: Option<String> }`
  - `pub fn render_lead(line: &LeadLine, links: &[LinkFact], score: Score) -> String`: one line,
    format of spec section 6 (`- L-3 [open, medium] <title> · for E-12 strong, E-15 moderate ·
    against E-18 weak · reason: <reason>`; a part is omitted when empty; a human lead still open
    gets `, added by a human, to check` after the level).
  - `pub fn render_leads(lines: &[LeadLine], links: &[LinkFact], assessment: &Assessment, rejected: &[i64]) -> String`:
    empty string when there are no lines and no rejected ids; otherwise header `Leads (confidence
    computed by the platform):`, non-dismissed leads by id, then `Dismissed by a human, do not
    reopen: L-2 <title>, …`, `Rejected evidence, do not cite: E-11, E-16`, `Ambiguous: L-3 and
    L-6 are equally supported.`, each only when non-empty.
- Produces (`policy`): `Scope::Case { team: Uuid, is_author: bool }`, `Action::CloseCase`
  (`as_str` "close_case"). `can`: TeamAdmin+ in `team`, or `is_author` and Operator+ in `team`;
  platform admin as always.

- [ ] **Step 1: Write the failing tests.** `investigation.rs`: `no_admitted_for_link_is_hypothesis`
  (only a link to rejected evidence → `Hypothesis`), `levels_follow_net` (net 2 → Low, 3 →
  Medium), `high_needs_two_sources` (net 6 from one source → Medium; same from two sources →
  High), `strong_against_caps_at_medium` (for 9 points, two sources, one strong against → net 6,
  Medium), `rejected_evidence_ignored`, `ambiguity` (Medium net 3 vs Medium net 4 → `Some((b,
  a))` with b the net-4 lead; net 3 vs 5 → None; a refuted lead never counts; one lead → None),
  `title_checks` (`""`, 201 chars, `"a\nb"` refused; `"  x  "` → `"x"`), `transitions` (each
  allowed pair true; `open→open`, `cold→solved`, `solved→unsolved` false),
  `render_matches_spec` (the five-line example of spec section 6 reproduced exactly),
  `render_empty_is_empty`. `policy.rs`: add `CloseCase` to `ACTIONS`; `close_case_rules`
  (author Operator true, author Viewer false, non-author Operator false, non-author TeamAdmin
  true, other team's TeamAdmin false, platform admin true).
- [ ] **Step 2: Run** `cargo test -p alert-sleuth-domain`, expect FAIL (unresolved module).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the domain tests, expect PASS, then the gates.
- [ ] **Step 5: Commit** `domain: investigation rules and CloseCase`.

---

### Task 2: Store — leads, admission, case status

**Files:**
- Create: `crates/store/src/leads.rs`, `crates/store/migrations/0010_investigation.sql`
- Modify: `crates/store/src/lib.rs`, `crates/store/src/models.rs`,
  `crates/store/migrations/snapshot.json`, `crates/store/src/cases.rs`,
  `crates/store/src/audit.rs` (five actions, and their lines in `audit_action_strings_are_stable`)
- Test: `crates/store/tests/store.rs`

**Interfaces:**
- Consumes: Task 1 enums (`as_str` for the values written).
- Produces (models): `Lead` and `LeadLink` per spec section 3; `Evidence` gains
  `admission_reason: Option<FieldVarchar<1, 500>>`, `admission_by: Option<…AppUser>`; `Case`
  gains `retained_lead_id`, `closed_by`, `closed_at` (all nullable, ON DELETE SET NULL).
- Produces (`store::leads`):
  - `pub async fn create(conn, case_id: Uuid, title: &str, origin: Origin, created_by: Option<Uuid>) -> Result<i64>`
  - `pub async fn for_case(conn, case_id: Uuid) -> Result<Vec<Lead>>` (by id)
  - `pub async fn get(conn, id: i64) -> Result<Option<Lead>>`
  - `pub async fn links_for_case(conn, case_id: Uuid) -> Result<Vec<LeadLink>>`
  - `pub async fn link(conn, lead_id: i64, evidence_id: i64, stance: Stance, strength: Strength) -> Result<()>`
    (raw sqlx `ON CONFLICT (lead_id, evidence_id) DO UPDATE`)
  - `pub async fn set_status(conn, id: i64, status: LeadStatus, reason: Option<&str>) -> Result<()>` (sets `updated_at`)
- Produces (`store::cases`):
  - `pub async fn set_admission(conn, evidence_id: i64, admitted: bool, reason: Option<&str>, by: Option<Uuid>) -> Result<()>`
  - `pub async fn set_status(conn, case_id: Uuid, status: CaseStatus, retained: Option<i64>, by: Option<Uuid>) -> Result<()>`:
    closing sets `closed_by = by`, `closed_at = now()`; `open` clears all three.
  - `pub async fn lock(conn, case_id: Uuid) -> Result<Option<Case>>`: `SELECT … FOR UPDATE`.
  - `add_run` gains `leads: &str` (after `map`), stored as `"leads"` in the question step payload
    beside `"map"` (`create` passes `""`), and a new variant `AddRun::Closed` returned when the
    locked case's status is not `open`.
- The store does not validate; callers pass checked values.

- [ ] **Step 1: Write the failing tests:** `leads_create_link_upsert` (link twice → one row with
  the second stance/strength), `lead_status_and_cascade` (deleting the case removes leads and
  links; deleting an evidence removes its links), `admission_round_trip` (reject → `admitted_ids`
  lacks it; restore → present, reason cleared), `case_close_and_reopen` (solved with retained →
  fields set; open → cleared), `add_run_on_closed_case` (returns `AddRun::Closed`),
  `question_payload_carries_leads`.
- [ ] **Step 2: Run them, expect FAIL.**
- [ ] **Step 3: Implement.** Migration also updates nothing in existing rows (`admission` already
  defaults to `admitted`, `status` to `open`).
- [ ] **Step 4: Run, expect PASS**, then the gates.
- [ ] **Step 5: Commit** `store: leads, evidence admission, case status`.

---

### Task 3: Agent — lead tools, turn message, prompt

**Files:**
- Create: `crates/server/src/detective/leads.rs`
- Modify: `crates/server/src/detective/mod.rs` (`memory_tools(ToolKit::Ask)` adds the three lead
  tools), `run.rs` (dispatch in `memory_call`), `prompt.rs` (system prompt lines; `question_text`
  appends `payload["leads"]` after the map when non-empty, separated by a blank line),
  `api.rs` (`follow_up` renders the section and passes it to `add_run`; `AddRun::Closed` → 409
  `case_closed`)
- Test: `crates/server/tests/detective.rs`, unit tests in `prompt.rs`

**Interfaces:**
- Consumes: Tasks 1 and 2.
- Produces (`detective::leads`):
  - `pub async fn tool(conn: &mut PgConnection, case_id: Uuid, tool: &str, args: &Value) -> anyhow::Result<String>`:
    success = the lead's `render_lead` line; refusal = `{"refused": "<sentence>"}` like the
    memory tools.
  - `pub async fn turn_section(conn: &mut PgConnection, case_id: Uuid) -> anyhow::Result<String>`:
    loads leads, links, evidence facts, runs `assess` and `render_leads`.
  - `pub async fn snapshot(conn, case_id) -> anyhow::Result<(Vec<Lead>, Vec<LeadLink>, Assessment)>`
    shared by `turn_section` and Task 4's detail view.
- Tool schemas (ruling: ids are integers, like `evidence_search`): `lead_open {title}`,
  `lead_link {lead_id, evidence_id, stance, strength}`, `lead_set {lead_id, status, reason}`;
  enum values listed in the JSON schemas.
- Rules (spec section 5), all checked against the database on every call: case is `open` (else
  "The case is closed."), lead and evidence belong to `case_id`, evidence admitted, lead not
  dismissed, `MAX_LEADS`, `MAX_LINKS`, dismissed-title clash (trimmed, case-insensitive), and
  `supported` needs a for-link to admitted evidence. Title and reason: `check_*` then `redact`.
- System prompt lines: the five bullets of spec section 6, wording kept, in `ASK_SYSTEM`.

- [ ] **Step 1: Write the failing tests** (fake LLM and fake MCP of 2a): `agent_builds_leads`
  (a turn calls `lead_open`, `lead_link`, `lead_set`; the follow-up's first LLM request carries
  `Leads (confidence computed by the platform):` with the line), `lead_tool_refusals` (one
  assertion per rule: other case's evidence, rejected evidence, 21st lead, 51st link, supported
  without for-link, line break in title), `dismissed_lead_is_frozen` and
  `dismissed_title_not_reopened` (Review Focus 1 and 2: set status `dismissed` through the store
  mid-test), `rejected_evidence_cited_is_corrected` (reject E-n through the store, model cites
  it, the correction round happens), `follow_up_on_closed_case_is_409`, and in `prompt.rs`
  `question_text_appends_leads` plus `no_leads_turn_unchanged` (payload without `"leads"` gives
  today's text exactly).
- [ ] **Step 2: Run them, expect FAIL.**
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run, expect PASS**, then the gates.
- [ ] **Step 5: Commit** `detective: lead tools and leads in the turn message`.

---

### Task 4: Human actions — endpoints, detail view, security docs

**Files:**
- Modify: `crates/server/src/detective/leads.rs` (handlers), `api.rs` (routes; `detail` adds
  leads, ambiguity, admission, close fields, rights), `SECURITY.md` (the six claims of spec
  section 10 with their test names), `docs/platform-design.md` only if it lists case statuses
- Test: `crates/server/tests/cases.rs`

**Interfaces:**
- Consumes: Tasks 1-3.
- Routes (spec section 7): `POST /api/cases/{id}/leads` `{title}` → `{ "id" }`;
  `POST /api/cases/{id}/leads/{lid}/dismiss` `{reason}`; `POST /api/cases/{id}/evidence/{eid}/reject`
  `{reason}`; `POST /api/cases/{id}/evidence/{eid}/restore`; `PUT /api/cases/{id}/status`
  `{status, retained_lead?}`. Success 204 except add (200).
- Errors: bad field, unknown status, missing or invalid `retained_lead` → 400 `invalid_input`;
  lead or evidence not in this case → 404; case closed (for lead/evidence actions) → 409
  `case_closed`; 21st lead → 409 `lead_limit`; disallowed transition → 409 `invalid_transition`;
  dismissing a dismissed lead → 409 `invalid_transition`.
- Authorization: lead and evidence actions `Action::RunTool, Scope::Team(team)`; status
  `Action::CloseCase, Scope::Case { team, is_author: case.created_by == user.user_id }`.
  Discovery cases (no team) → 400 `invalid_input` for all five.
- Status change runs in one transaction: `cases::lock`, `can_transition`, `set_status`, then
  `cases::request_cancel` on the case's run when closing (a finished run is fine), then audit.
- `detail` adds: `case.retained_lead_id`, `case.closed_at`; `leads: [{ id, title, status, origin,
  reason, level, net, links: [{ evidence_id, stance, strength }] }]`; `ambiguous: [a, b] | null`;
  each evidence view gains `admission`; `rights: { act: bool, close: bool }` from `policy::can`.

- [ ] **Step 1: Write the failing tests:** `viewer_gets_403_on_each_action` (five calls),
  `non_author_operator_cannot_close`, `author_and_team_admin_can_close`,
  `reject_then_restore_moves_level` (Review Focus 3, via `detail`), `close_then_reopen`
  (Review Focus 4), `close_cancels_running_run` and `closed_case_rejects_actions` (Review Focus
  5), `lead_in_other_case_is_404`, `human_lead_limit_409`, `solved_needs_retained_lead`,
  `token_in_title_is_redacted`, `audit_has_ids_only` (no title or reason in details).
- [ ] **Step 2: Run them, expect FAIL.**
- [ ] **Step 3: Implement**, then write the `SECURITY.md` rows.
- [ ] **Step 4: Run, expect PASS**, then the gates.
- [ ] **Step 5: Commit** `server: human investigation actions`.

---

### Task 5: Web — Leads panel, reject, close

**Files:**
- Create: `web/src/Leads.tsx`
- Modify: `web/src/Conversation.tsx` (Leads tab in the `SideRail`; Reject/Restore on each
  `Source`, struck out when rejected; status badge, Close dialog and Reopen in the header;
  composer disabled when closed), `web/src/api.ts`, `web/src/i18n/en.ts`, `fr.ts`

**Interfaces:**
- Consumes: Task 4 API.
- Produces (`api.ts`): types `LeadView`, `CaseRights`; `addLead(caseId, title)`,
  `dismissLead(caseId, leadId, reason)`, `rejectEvidence(caseId, id, reason)`,
  `restoreEvidence(caseId, id)`, `setCaseStatus(caseId, status, retainedLead?)`.

- [ ] **Step 1: Implement** per spec section 9: rows with status and level badges and for/against
  counts, expand to links (`E-n` opens the source panel, like citations do), "ambiguous" banner,
  dismiss and reject ask for a reason in a small inline form, controls hidden when
  `rights.act` / `rights.close` is false, refresh the case after each action. Follow the look of
  the existing rail sections.
- [ ] **Step 2: Verify** `cd web && npm run typecheck && npm run build` pass; the manual pass
  needs `just dev`, run only with the user's consent.
- [ ] **Step 3: Commit** `web: Leads panel, evidence rejection, case closing`.
