# P1 "brain" design: the Detective

Date: 2026-11-10. Status: draft, awaiting maintainer review. Supersedes nothing; extends
`docs/platform-design.md`.

## 1. Purpose

basile's value is the agent that searches messy, incomplete sources through MCP, extracts
what matters, and tells an engineer what probably happened, with evidence. P0 delivered the
platform (OIDC, roles, audit, LLM and MCP connectors, portal). P1 delivers that agent.

Success looks like this: an operator types a question, optionally with a link to an alert, ticket
or dashboard; within minutes they get a conclusion whose every claim cites evidence they can open,
a confidence level computed by code, and commands proposed for a human to run. The platform gets
cheaper and faster with use, because it remembers what it learned.

## 2. Scope

In scope for P1:

- A free-question entry point ("Ask"), and playbooks (framed analyses) that produce reports.
- Cases: the investigation workspace, with evidence, exhibits, notes, leads, timeline and
  conclusion.
- A team model: teams, per-team roles, per-team visibility and per-team tool access.
- MCP tool toggles by category and per tool, per team within a platform ceiling.
- The agent loop with specialised roles, a deterministic forensics lab, a learned knowledge base
  (the casebook), clarification, user feedback, and a periodic reviewer (the Superintendent).
- Background execution, live streaming, budgets.
- Scheduled playbook runs (nights, weekends).
- i18n: English default, French at start, CJK-safe.
- Local accounts beside OIDC, so the platform works without an IdP (section 12).
- Caching of model prompts and of source data (section 14).

Out of scope, by decision:

- Any action on infrastructure. Credentials stay read-only. A read-only mode refuses action
  requests, diagnoses read-only and proposes commands for a human. The run status
  `pending_approval` is reserved for a later "request execution" flow; nothing uses it in P1.
- Launching Kubernetes Jobs, Rundeck jobs or similar from the platform.
- A workflow engine, DAGs, or inbound orchestration API and service accounts.
- Alert-driven triggers (they will reuse the scheduled-run path later).
- Outbound notifications (Slack, e-mail): results land in the app.
- An basile MCP server exposing case tools (after P1).
- Embeddings and vector search (deterministic fingerprints first).
- Self-modifying prompts.

## 3. Vocabulary

The product uses a detective taxonomy, in the UI and in the code.

| Term | Meaning |
|---|---|
| Investigator | A human user. |
| Detective | The agent as a whole. |
| Case | An investigation: a conversation with persistent evidence. |
| Evidence | An item collected from a source, with chain of custody. |
| Exhibit | An uploaded item (log file, screenshot), numbered A, B, … |
| Note | A human remark in a case. |
| Lead | A hypothesis, with evidence for and against. |
| Report | The frozen output of a playbook run. |
| Playbook | A framed analysis: input form, instructions, allowed tool categories, report template. |
| Casebook | The learned knowledge base (aliases, recipes, source notes). |
| Precedent | A solved case that later runs can find by fingerprint. |
| Inspector, Tracker, Analyst, Superintendent | Agent roles (section 6). |
| Forensics lab | Deterministic and classical-ML code; no LLM. |

## 4. Architecture

Our own loop, built on `llm-providers-connector` (tool calls, streaming) and `rmcp`. Not rig, not
a Python sidecar: the loop is small, and owning it is what lets us enforce the tool allowlist,
chain of custody and budgets in code.

A piece becomes its own crate when it has a real boundary: no dependency on basile's types,
its own tests, and a use outside this repository. Two pieces qualify in P1.

| Crate | P1 additions |
|---|---|
| `forensics` (new, pure, reusable) | The forensics lab (section 9): log templating, anomaly and change-point detection, time correlation, identifier extraction, fuzzy name matching, redaction, compaction, fingerprints. It knows nothing of cases or teams: inputs are lines, series and strings. Publishable on its own. |
| `domain` (pure, no IO) | Case, Evidence, Lead, Report types and status transitions; team-aware `policy::can`; tool-category and effective-toolset functions; confidence computation; citation checks; budget accounting; cache-key and TTL rules; password policy. |
| `store` | Persistence for all of the above; job queue extended with leases and steps; casebook; schedules; feedback; local accounts; the source-data cache; `store::ping` (removes sqlx from `server`). |
| `connectors` | Unchanged. Prompt-cache support (cached-token accounting, request bytes as cache key) already lives in `llm-providers-connector`; anything missing there, such as explicit cache breakpoints, is added upstream in that crate rather than worked around here. |
| `server` | A `detective` module: triage, the loop, role dispatch, job worker, SSE stream, scheduler tick. HTTP handlers for cases, reports, playbooks, casebook, proposals, teams, toggles. |
| `web` | Ask, Cases, Reports (History), playbook forms, admin pages. |

The detective (agent loop) stays a module of `server`. It becomes a crate when a separate worker
process or a second consumer exists; extracting it earlier would need a persistence trait with a
single implementation.

### Run flow

1. Triage classifies the request (section 7).
2. A run is enqueued as a job. An in-process worker claims it.
3. The run context is assembled in a fixed order to keep the prompt prefix stable (section 14):
   role instructions, tool definitions (sorted), environment map and confirmed casebook entries
   for the team's sources, then case-specific content (admitted evidence, notes, precedents, the
   question).
4. The Inspector plans and delegates to the Tracker and the Analyst. Each delegated mission runs
   in its own short context and returns compact results.
5. Useful tool results become evidence (chain of custody, redaction, compaction). Leads are
   updated.
6. The run ends with a conclusion (case) or a report (playbook): cited evidence, confidence,
   rejected leads with reasons, proposed commands, and limits.
7. Every step is persisted and streamed to the UI.

## 5. Entry points and scope guard

- **Ask.** A free question in the UI. It may contain links. The agent never fetches a link
  itself (SSRF): the host is matched against the configured MCP sources, and the link becomes a
  tool query on that source. Links to unknown hosts are reported back, not followed.
- **Playbooks.** Built-in playbooks live in code (alert triage, incident investigation, service
  health, deploy review). Admin-defined playbooks live in the database, with audit. A playbook is
  data run by the same loop.
- **Scheduled runs.** Section 13.

The scope guard has three layers. Only the first one is a security boundary.

1. **Code.** The model only receives the effective toolset (section 12). The server rechecks
   every tool call against that set and rejects anything else, including invented tool names.
2. **Triage.** A short LLM classification: `investigation`, `action_request`, `off_topic`,
   `vague`. Off-topic requests are refused and audited. Action requests in read-only mode are
   refused with a read-only diagnosis and proposed commands. Vague requests go to clarification.
3. **System prompt.** It states the platform's purpose and refusal rules.

Writing reports, evidence, leads and casebook entries is a write to the platform's own database,
not to infrastructure, so it is allowed in read-only mode. Internal agent tools
(`case.add_evidence`, `case.add_lead`, `dispatch_tracker`, `consult_analyst`,
`ask_investigator`) are platform tools, always available to the matching role.

## 6. Agent roles

A role is data: instructions, a tool subset, an output schema, and a model chosen in the app by
the platform admin. One loop runs every role.

| Role | Does | Tools |
|---|---|---|
| Inspector | Orchestrates, plans, delegates, maintains leads, writes the conclusion. | `dispatch_tracker`, `consult_analyst`, `ask_investigator`, case tools. |
| Tracker | Searches messy sources and reconciles identifiers using the environment map and casebook; produces evidence. | The effective read toolset; the forensics lab. |
| Analyst | Reasons on admitted evidence: causality, chronology, for and against. | None external. It never sees unadmitted or raw data, which shrinks the prompt-injection surface. |
| Superintendent | Periodic reviewer (section 11). | Read-only queries on the platform database; writes proposals only. |

Delegation returns summarised evidence references, never raw tool output, so the Inspector's
context stays small.

## 7. Clarification

`ask_investigator(questions)` pauses the run: state is saved, the job goes to
`waiting_for_input`, the worker is freed, no tokens are spent while waiting. The answer resumes
the run at the step where it stopped.

The agent asks:

- before starting, when triage finds the request vague (no identifiable service, no time window);
- during the run, when the Tracker reports missing data (an unknown alias with too many
  candidates, no source covering the period, access denied).

Cost rule: ask when searching would be expensive or risky (more than a configured number of
candidate sources, or no time window). Do not ask what the lab can find for free.

Format: at most three questions at once, with suggested choices from the environment map and the
casebook when possible plus a free answer, preceded by what has been done so far.

Answers become notes with human provenance. An answer that resolves an alias is written to the
casebook as `confirmed` for that team.

## 8. Cases, evidence, leads, confidence

### Case

A case belongs to one team. Statuses: `open` → `solved` | `unsolved`; any of them → `cold`.
Visible to the team's members and platform admins; it can be shared with other teams or with
everyone. Viewers read; operators open cases, run playbooks and contribute to any case of the
team; the author, team admins and platform admins close or delete.

Deleting a case erases its content. The audit keeps "X deleted case Y" without content. Reports
that cited its evidence show "evidence deleted".

### Evidence

One model, shared by cases and reports.

- Chain of custody: source, tool, exact arguments, time window, collected at, collector (agent
  role or user), hash of the raw content.
- Two layers of content: the raw content (redacted, size-capped) is stored and viewable; the
  compact form produced by the lab is the only form any LLM sees.
- Kind: `collected` or `exhibit`.
- Admission status: `submitted`, `admitted`, `rejected`.
  - Collected by the agent during a live run: `admitted` automatically; the user can reject it.
  - Uploaded by a human: `admitted` by the uploader.
  - Submitted from outside the live run: `submitted` until a human admits or rejects it.
  - Only admitted evidence can be cited.

Exhibits are hostile input: size cap, content-sniffed type, served as attachment with no inline
SVG execution, stored in Postgres in P1, passed to the LLM as untrusted data.

Redaction is deterministic and runs before storage and before any LLM call: tokens, keys,
passwords in URLs, authorization headers, plus configurable patterns (e-mails, IPs). Removed text
becomes `[redacted:<kind>]`.

### Leads and confidence

A lead is a hypothesis linked to evidence. Each link has a stance (`for`, `against`) and a
strength (`weak`, `moderate`, `strong`), labelled by the LLM. Lead status: `open`, `supported`,
`refuted`, `dismissed` (by a human).

Confidence is computed by a pure function in `domain`, never stated by the LLM. Levels:
`hypothesis`, `low`, `medium`, `high`.

- No admitted evidence: `hypothesis`.
- `high` requires at least two independent sources.
- A strong contrary link caps the lead at `medium`.
- If the two best leads are close, the conclusion is marked ambiguous.

### Citations

The conclusion cites evidence by ID (`[E-12]`). The server checks that each cited ID exists, is
admitted, and belongs to the case or to a report the case references. A claim without a valid
citation is shown as unsupported. An invalid citation is flagged, not sent back: the model's reply
to a correction tends to replace the whole report with a partial fix.

### Timeline, conclusion, reports

- The timeline is derived from evidence timestamps, with optional manual entries.
- The conclusion holds a summary, the retained lead with its level, rejected leads with reasons,
  limits (sources unavailable, checks not possible), and proposed commands, labelled "for a human
  to run" and never executed.
- A report is a frozen snapshot that references evidence (no copy). Re-running a playbook creates
  a new report linked to the previous one. A case can cite a report (`@report-123`) or generate
  one (for example a post-mortem).

## 9. Forensics lab

Deterministic code and classical statistics where they beat an LLM on cost, speed or
reliability. Pure functions in `domain`, tested on fixed data.

- Log templating (Drain-like): thousands of lines become a few templates with counts and first
  and last occurrence.
- Metric anomaly and change-point detection, with outlier-robust statistics and comparison to the
  same period one day and one week earlier.
- Time-window correlation of deploys, config changes and alerts.
- Identifier extraction by regex: trace IDs, pods, versions, commit hashes.
- Fuzzy name matching to propose casebook aliases. The LLM only settles ambiguous cases.
- Redaction and compaction (section 8). Every large tool result goes through the lab before it
  enters a context.
- Fingerprints for precedents: service, alert, log template IDs.

## 10. Casebook, feedback, precedents

### Casebook

One table, three kinds of entries, each scoped to a team and a source.

| Kind | Example |
|---|---|
| Alias | "the shop" → index `ecom-prd-*` on ES-prod |
| Recipe | error rate of a service → this PromQL, with `{service}` as parameter |
| Source note | "logs are kept 7 days here"; "the service field is `app_name`" |

Each entry records its provenance (case and evidence that taught it), a count of successful uses,
and the last verification date. Statuses: `learned` (automatic, used as a hint), `confirmed` (by
a human), `rejected`.

- A use that works raises the count; a failure demotes the entry and flags it.
- Confirmed entries go first and join the stable, cached prompt prefix.
- The lab resolves known aliases without an LLM call.

Security: learned entries derive from tool output and are untrusted. The casebook grants no
access, it only points within sources the team already has. A learned entry is re-verified when
used before it can back evidence. Rejecting an evidence item deletes the entries it produced.
Admins see, confirm, edit and delete entries in Platform → Casebook, with audit.

### Feedback

On a conclusion or a report, and optionally on a lead: useful or not useful, an optional comment,
and optionally the real cause. One feedback per person and object, editable.

- Through evidence provenance, the casebook entries that contributed are reinforced or demoted.
- A real cause becomes a note with human provenance.
- Comments and real causes are untrusted data when they enter a context later.

### Precedents

A solved case with positive feedback, or with a real cause given, becomes a precedent. At the
start of a run, the lab looks up precedents with a matching fingerprint and the Inspector gets
them as hints ("similar incident on 3 October, cause: connection pool saturation [case #41]").

## 11. Superintendent

A role run periodically by the job queue (schedule in config), never on an investigation's path.
Most of its work is statistics; one LLM call at the end writes the proposals. It never applies
anything.

| Proposal | Example |
|---|---|
| Casebook clean-up | Confirm an alias used 23 times without failure; delete an entry failing for 10 days. |
| Playbook improvement | A diff of instructions, backed by the cases with negative feedback. |
| Model per role | Same usefulness rate for the Tracker on a cheaper model. |
| Data hygiene | A service is labelled `checkout` in Prometheus and `shop-checkout` in ES. |
| New playbook | Fourteen free questions this month of the same shape. |
| Recurring problem | Five cases in two months with the same fingerprint. |

Each proposal carries its justification (cases and figures cited), the expected gain and, when
possible, the exact diff. It appears in Platform → Proposals. Accepting applies it through the
normal audited path; rejecting is remembered so it is not proposed again.

It runs per team with that team's rights; team proposals go to the team admin. At platform level
it only sees aggregates without content (cost, usefulness rates, tool failures). Its budget per
run is capped.

## 12. Teams, policy, tool toggles

### Accounts

Two account sources, enabled by deployment config: `oidc`, `local`, or both. The product must work
for a company without an IdP.

- OIDC is unchanged from P0.
- Local accounts are created in the app by a platform admin. The first platform admin is created
  with a CLI command (`basile create-admin`) that reads the password from the terminal,
  never from an argument, environment variable or file.
- Passwords are hashed with argon2id. Minimum length 12; no composition rules.
- A new account gets a one-time link to set its password; nobody types another person's password.
- Login failures are throttled per account and per source address, and audited. An unknown user
  and a wrong password take the same time and return the same error.
- Both sources produce the same session; everything after login is identical.
- Local users get their team memberships assigned in the app, since they have no IdP groups.
- `dev-auth` stays a debug-only feature, never in release.

### Teams

- The IdP group that grants platform admin is set in deployment config (GitOps), so no one can
  lock the platform out from the UI.
- Teams, the mapping IdP group → (team, role), and local users' memberships are managed in the
  app, with audit.
- Roles per team: `viewer`, `operator`, `team_admin`. `platform_admin` is global.
- Memberships are frozen into the session at login; this is documented.

### Policy

`policy::can(user, action, scope)`, with `scope` either `Team(id)` or `Platform`, and `user`
holding memberships and the platform-admin flag. A pure function, tested with an exhaustive table
of role × action × scope. Denials are audited.

A team scopes: MCP sources (a source can be shared by several teams), tool categories and
per-tool overrides within the platform ceiling, playbooks, and features (portal cards, cases,
reports, LLM budget). A run uses only its case team's rights, never the union of the user's
teams.

### Tool toggles

- Category from MCP annotations: `readOnlyHint` → read; `destructiveHint` → destructive;
  anything else, including no annotation → write. Annotations are hints declared by the MCP
  server; an admin can correct a tool's category.
- Platform ceiling (platform admin): per source, each category on or off, with per-tool
  exceptions.
- Team (team admin): a subset of the ceiling.
- Playbook: the categories it needs.
- `effective = ceiling ∩ team ∩ playbook`, reduced to read when the platform is in read-only
  mode. A pure function.
- A tool newly listed by an MCP server: if annotated read, it follows its category's setting;
  otherwise it is off until an admin reviews it, and it is flagged "new" in the UI.
- Read-only credentials remain the last barrier.

## 13. Execution, streaming, budgets, schedules

### Execution

- A run is a job. Workers run in-process, with a configurable concurrency. A job is claimed with
  `FOR UPDATE SKIP LOCKED` (as `store::jobs::claim` does today) and a lease renewed by heartbeat.
- Every step (LLM turn, tool call, delegation) is persisted before the next one starts.
- When a pod dies, the lease expires and another worker resumes at the last step. An interrupted
  read call is replayed. (A write tool would never be replayed automatically; none exists in P1.)
- Cancellation sets a flag checked between steps.
- Run statuses: `queued`, `running`, `waiting_for_input`, `pending_approval` (reserved),
  `succeeded`, `failed`, `cancelled`, `budget_exhausted`.

### Streaming

- Server-sent events. The database is the source of truth; each step has a sequence number;
  reconnecting with `Last-Event-ID` replays from the database.
- Across replicas, Postgres `LISTEN/NOTIFY` wakes the pod that holds the SSE connection. No Redis.
- Streamed: summarised steps, evidence added, leads updated, questions asked, conclusion text
  token by token. Raw tool results are never streamed.
- Subscribing goes through the session and `policy::can` on the case's visibility.

### Budgets

- Per run: tokens, tool calls, steps, wall time. Defaults per playbook; team admins adjust within
  the platform ceiling.
- Per team: a monthly budget from the usage ledger; warning at 80 %, new runs blocked at 100 %
  (configurable).
- A run that hits its limit gets one last call to write a partial conclusion, then ends as
  `budget_exhausted`. "Continue with +X" is a new allocation, audited.
- The usage ledger records, per step: role, model, input, output and cached tokens, cost.

### Loop protection

- A repeated tool call is served from the source-data cache (section 14) and the Inspector is told
  it was already done.
- A configured number of steps without new evidence or lead forces either `ask_investigator` or a
  conclusion.
- Timeout per tool call. A failing source is a visible step and appears in the conclusion's
  limits.

### Schedules

- A schedule holds: cron expression, IANA time zone, playbook, inputs, team, creator.
- One scheduler tick, guarded by a Postgres advisory lock so a single replica fires, enqueues jobs
  on the existing queue.
- Only read playbooks can be scheduled.
- Rights are the team's, re-evaluated at each run; each run is audited; the budget is charged to
  the team, with a separate ceiling for unattended runs.
- A question asked during an unattended run waits in `waiting_for_input` until someone answers.
- Results appear in History with a badge.

## 14. Caching

Economy is a requirement. Two caches, with different rules.

### Prompt cache (tokens)

Providers and LiteLLM cache a prompt by its exact prefix. One changed byte early in the prompt
makes every token after it full price. The rules that keep the prefix stable:

- Fixed order, most stable first: role instructions, tool definitions, environment map, confirmed
  casebook entries, then case content, then the conversation.
- Deterministic serialisation: tools sorted by name, JSON with a stable key order, no generated IDs.
- Nothing volatile in the prefix: the current time, run ID and budget left go in the latest
  message, never in the instructions.
- Snapshot at run start: the toolset, environment map and casebook entries used by a run are
  frozen for its whole duration. Changes made meanwhile apply to the next run.
- Append-only history: earlier turns are never edited or summarised during a run. Compaction
  happens only at a delegation boundary, where a specialist starts a fresh, short context of its
  own.
- Explicit cache breakpoints after the stable prefix where the provider supports them.
- The usage ledger records cached tokens per step; Platform → Quality shows the hit rate per role
  and playbook.
- A test asserts that two turns of a run, and two runs of the same role, team and playbook,
  produce a byte-identical prefix.

### Source-data cache (MCP results)

- Only results of read tools are cached, after redaction, size-capped. Secrets never enter it.
- Key: source, tool, normalised arguments, time window. A relative window ("last 15 minutes") is
  turned into absolute bucketed bounds first, so equal questions share a key.
- TTL by kind of data:
  - a window that ended more than a settling delay ago is immutable: long TTL (hours);
  - a window that includes now: short TTL (one to five minutes);
  - listings (services, indices, dashboards, alert rules): medium TTL (around an hour).
  - Defaults are per source, adjustable by the platform admin.
- A cache hit never bypasses access control: the effective toolset is checked before the cache
  is read, so a result fetched for one team is served to another only if that team may call the
  same tool on the same source.
- Lab outputs (log templates of a result) are cached by content hash, so the same logs are never
  templated twice.
- Storage: an `UNLOGGED` Postgres table, shared by all replicas, purged by a periodic job. It adds
  no component to deploy. Valkey (the open-source Redis fork) becomes a deployment option only if
  measured load shows Postgres is the bottleneck.

## 15. i18n

- English default, French at start.
- Typed dictionaries `en.ts` and `fr.ts`; the typecheck fails on a missing key.
- Native `Intl` (PluralRules, DateTimeFormat, NumberFormat, RelativeTimeFormat); no dependency.
- Language from the browser, overridable by a per-user preference stored in the database.
- The API returns stable error codes, which the UI translates.
- The agent answers in the question's language, otherwise the UI language. Built-in prompts stay
  in English.
- CJK: explicit fallback fonts (Noto Sans CJK, PingFang, Hiragino, Microsoft YaHei, Malgun
  Gothic), `<html lang>` set; truncation by character, never by byte; CJK strings in Rust and UI
  tests.

## 16. Navigation

- Everyone: Ask, Investigations (playbooks), History (cases and reports), Tools (portal).
- Platform section, admins only: Audit log, Connections, MCP tools, Playbooks, Teams, Casebook,
  Proposals, Quality (usefulness rate and cost per playbook, role and model).
- The navigation reorganisation ships with the first P1 screen.

## 17. Security summary

Each item names the vulnerability class and the test that guards it; each goes into SECURITY.md
when it lands.

| Class | Guard | Test |
|---|---|---|
| Broken access control | `policy::can` with team scope; denials audited | Exhaustive policy table; every `/api/*` route returns 401 without a session; cross-team case access returns 403 |
| Excessive agency | Effective toolset filtered and rechecked per call | A model calling a tool outside the set is rejected and the call is not made |
| SSRF | Links mapped to configured sources, never fetched | A link to an unknown host is not requested |
| Prompt injection | Tool output, exhibits, casebook, feedback are untrusted data; Analyst sees admitted compact evidence only; casebook grants no access | Injected instructions in a tool result cannot add a tool or change scope |
| Secret exposure | Redaction before storage and before the LLM | Redaction tests on tokens, keys, URLs with passwords, auth headers |
| Hostile upload | Size cap, sniffed type, served as attachment | Oversized and SVG uploads |
| Hallucinated evidence | Citation check | Citations to missing, unadmitted or other-case evidence are rejected |
| Cost exhaustion | Per-run and per-team budgets | A run stops at its budget with a partial conclusion |
| Credential stuffing, brute force | Login throttling; argon2id; same response for unknown user and wrong password | Throttling after repeated failures; stored hash is argon2id; both failure cases return the same error |
| Cross-team data leak through the cache | Toolset checked before the cache is read | A team without the tool gets no cached result fetched by another team |
| Secret exposure through the cache | Only redacted results are cached | A result containing a token is cached redacted |

## 18. Sub-projects and order

Each gets its own plan and its own commits.

0. i18n, plus the audit findings deferred to the start of P1: audited denials, cookie-flag test,
   operator 403 on `llm-test` with no usage row, the `/api/*` 401 loop, `sessions::purge_expired`
   scheduled, `store::ping`, audit endpoint moved out of `lib.rs`, typed audit actions, role
   freeze documented, ADRs for raw SQL and for sessions and `dev-auth`, request tracing and a
   configurable LLM timeout, `llm.test` usage and audit in one transaction.
1. Local accounts, teams and team-aware policy, MCP tool toggles.
2. Cases and the agent loop: roles, the `forensics` crate, prompt and source-data caches, evidence, leads, confidence, citations, execution,
   streaming, budgets, Ask and the first playbooks, navigation.
3. Clarification.
4. Discovery job building the environment map.
5. Casebook (generalised match tables), feedback, precedents.
6. Superintendent and proposals.
7. Scheduled runs.

## 19. Testing

- `domain` and `forensics`: unit tests for every pure function (policy table, effective toolset,
  confidence, citations, lab algorithms on fixed data, redaction, fingerprints, budgets, cache keys
  and TTLs, prompt-prefix stability), including CJK input.
- `store`: tests against the shared test database (`basile_test`).
- `server`: HTTP tests as in P0, with an LLM stub returning scripted tool calls and an MCP stub,
  so the loop, the toolset recheck, pausing, resuming after a lost lease and budget exhaustion are
  tested without a real model.
- `web`: typecheck covers dictionary completeness; the first browser end-to-end test arrives with
  the first P1 screen (lifts the T4 exception).
- The first blind usability test runs on Ask and one playbook, before the first release (lifts the
  A3 exception).
