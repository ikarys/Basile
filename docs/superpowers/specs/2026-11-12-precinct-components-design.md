# Precinct: a core and independent components

Status: draft, pending review.

Supersedes: brain design (`2026-11-10-brain-design.md`) section 4 (architecture), the role table of section 6, and section 14 (caches).

## 1. Purpose

Today the agent loop (`crates/server/src/detective/run.rs`, struct `Ctx`) holds the whole
`AppState`: database pool, MCP clients, LLM client. Discovery, leads and the evidence tools share
that module. The coming components (Limier, Superintendent, later a learned "System 1") would
inherit the same reach: any component could read or write anything, and one component's prompt or
data could steer another.

Goal: each component has a narrow, explicit scope, and one core supplies everything shared:
security, tool access, model access, persistence, audit.

Success:

- a component crate cannot compile code that touches the database or a connector;
- a component calling a tool or writing a record kind outside its mandate is refused at run time,
  with a visible step;
- after the extraction, every existing detective test passes unchanged.

## 2. Vocabulary

| term | meaning |
|---|---|
| Precinct | core crate `precinct`; UI label "Commissariat" in French, "Precinct" in English |
| Component | a crate implementing one role: Investigator (UI fr "Enquêteur"), Analyst (UI fr "Analyste"), Limier, Discovery, Superintendent |
| Case | shared blackboard for one investigation; French UI "Dossier" |
| Archives | archived cases: read-only, searchable by their team; French UI "Archives" |
| Mission | one execution of a component on a case or on the platform, equal to one run row, with its own context, budget, and mandate |
| Mandate | the capability object precinct builds for one mission; the only handle a component gets |
| Learned entry | knowledge a component learned (map alias, casebook entry, correlation link): usable at once, flagged as not checked by a human until confirmed, dropped after repeated misses |
| Proposal | a change outside learned knowledge, pending human approval: label/annotation suggestion, alert-rule suggestion, Superintendent proposal |

## 3. Crates and dependency rule

| crate | role | may depend on |
|---|---|---|
| domain | pure types and `policy::can` | no internal crate |
| forensics | pure lab: digest, templates, embedded JSON | none |
| store | Postgres persistence | domain |
| connectors | LLM and MCP clients | none internal |
| precinct | mandate, tool gateway, model gateway, mission engine, job worker, approval queue | domain, forensics, store, connectors |
| investigator | Investigator component | domain, forensics, precinct only |
| analyst | Analyst component | domain, forensics, precinct only |
| limier | Limier component | domain, forensics, precinct only |
| discovery | Discovery component | domain, forensics, precinct only |
| superintendent | Superintendent component | domain, forensics, precinct only |
| server | HTTP (Axum), auth, SSE, wiring | everything |

Rule: component crates never depend on `store`, `connectors`, `server`, nor on each other. A check
in `just lint` reads `cargo metadata` and fails on a forbidden edge.

Why crates and not modules: the boundary is a dependency boundary. Cargo enforces it at compile
time; modules would rely on review alone. This is the real boundary the project rules require
before adding a crate.

## 4. The mandate

One concrete struct, no trait. Precinct builds it at mission start from the run row, the actor,
the team, the settings snapshot and the component's declaration.

- **Tool gateway.** The effective toolset for this component and team (allowlist, tool toggles,
  `READ_ONLY_MODE`). Every call is rechecked against it and through `policy::can`, with
  repeated-call detection, a per-call timeout and the call budget. Every result is stored as
  evidence with its chain of custody: raw kept up to 200k characters, the model sees the digest,
  redaction applied. The internal memory tools (`memory_search`, `evidence_search`) are served by
  the gateway and are not counted as tool calls. Source-data cache for read tools is owned here;
  see Caches (precinct-owned).
- **Model gateway.** The model the platform admin configured for this component, prompt-cache-stable
  request assembly, one usage ledger row per model call (component, model, input, output and cached
  tokens), and the token and wall-time budget. The component never sees a provider, a URL or a key.
  Prompt cache and stable assembly are owned here; see Caches (precinct-owned).
- **Scoped writes.** A component writes only the record kinds its declaration lists (table below);
  any other write is refused with a `rejected` step.
- **Shared plumbing.** Steps log and streaming, a cancellation flag checked between steps, audit
  events.

Budget: tool calls (source calls only), tokens, wall time. No step limit.

| component | allowed writes |
|---|---|
| Investigator | evidence, leads, conclusion, mission request for Limier, question to human |
| Analyst | evidence, hypotheses, conclusion, follow-up Investigator request, proposals (alert-rule suggestion) |
| Limier | evidence, proposals, question to human |
| Discovery | learned entries (entity, alias, relation), proposals (label/annotation suggestion) |
| Superintendent | proposals |

## 5. Case and archives

- Every mission works on a case.
- The case is the shared blackboard: evidence, leads, conclusion, proposals, missions (runs) and
  their steps.
- Precinct owns the case. Components read and write it only through their mandate.
- Case lifecycle: `open` -> `closed` -> `archived`.
- A closed case can be reopened.
- An archived case is read-only and cannot be reopened.
- A new case can link to an archived case as a `related case`.
- Archiving is a human action, or a retention setting.
- Retention setting: closed for N days, platform setting, default 30 days.
- Deleting an archived case is never automatic. It needs a human. This is a repository rule.
- Archives are searchable by the team that owns the case.
- Search fields: text, service, alert labels, date.
- Precinct exposes archive reads through the gateway's memory tools.
- `memory_search` covers archived cases of the same team.
- These reads are not counted as tool calls.
- Access is scoped by `policy::can`.
- Archives never feed a prompt directly as truth.
- A finding from an archived case reaches the casebook only as a learned entry (section 11), flagged
  as not checked.
- Domain adds `archived` to case status transitions.
- Tests: an archived case refuses writes and reopen. `memory_search` returns archived cases of the
  team only.

## 6. Entry desks

- No new component for "Demander".
- Ask desk (French UI "Demander", the "prompt agent" that exists today): a conversation with a
  tool-using agent, as in a coding assistant, not a one-shot request.
- One conversation is one case; each user message is one turn, and each turn is one Investigator
  mission on that case (`2026-11-10-ask-conversation-design.md`).
- Earlier turns stay in the model's context; the history is append-only, so the cached prefix
  keeps hitting from one turn to the next.
- Within a turn the agent calls tools as often as its budget allows, may ask the person a question
  (`waiting_for_input`), and streams its steps; the person can cancel a turn.
- The person can change the enabled connectors between turns; the change applies from the next
  turn.
- Analysis desk (French UI "Analyse"): an alert arrives through an Alertmanager-compatible webhook,
  or a schedule fires.
- Precinct starts an Analyst mission.
- The Analysis desk is unattended.
- Both desks are thin.
- They live in `server` (HTTP).
- They only ask precinct to open a case and enqueue a mission.
- They contain no case logic.

## 7. Caches (precinct-owned)

- This section reuses the cache rules from brain design section 14
  (`2026-11-10-brain-design.md`) and places them in precinct.
- Caches are owned by precinct gateways.
- Components cannot read or write a cache directly.
- This prevents one component from poisoning another component's results.
- Storage is one UNLOGGED Postgres table.
- A periodic job purges it.
- No new deployed component is added.

Prompt cache:

- In the model gateway.
- The component never assembles the raw request.
- It hands typed parts to the gateway.
- The gateway assembles them in a fixed order, most stable first:
  1. component instructions
  2. tool definitions sorted by name
  3. environment map snapshot
  4. confirmed casebook snapshot
  5. case content
  6. conversation
- Deterministic serialisation uses stable key order and no generated ids.
- Volatile data (time, run id, budget left) appears only in the latest message.
- The snapshot of toolset, map, and casebook is frozen at mission start.
- History inside a mission is append-only.
- Compaction happens only at a mission boundary.
- Explicit cache breakpoints are used where the provider supports them, in
  `llm-providers-connector`, upstream.
- The ledger records cached tokens per call.
- Platform -> Quality shows hit rate per component.

Source-data cache:

- In the tool gateway.
- It stores read tool results only.
- Results are stored after redaction and are size-capped.
- Secrets never enter it.
- Key: source, tool, normalised arguments, time window turned into absolute bucketed bounds.
- TTL by kind:
  - closed window: long, hours
  - window including now: short, 1-5 min
  - listings: medium, about 1 h
- Defaults are per source and platform-admin adjustable.
- Access is checked before the cache is read.
- A hit never bypasses the effective toolset.
- A repeated call inside a mission is served from the cache.
- The model is told that the result came from the cache.
- A cache hit is not a source tool call for the budget.

Lab cache:

- Forensics outputs (digest, log templates) are keyed by content hash.

Tests:

- Two turns of a mission and two missions of the same component and team produce a byte-identical
  prefix.
- A cache hit after permission removal is refused.

## 8. Components

| component | trigger | reads | writes | model output |
|---|---|---|---|---|
| Investigator | Ask desk question or follow-up on a case | case, evidence, leads, environment map, confirmed casebook | evidence, leads (add/update/link/admit), conclusion, mission request for Limier, question to human | conclusion with citations |
| Analyst | alert webhook (Alertmanager-compatible) or schedule | alerts, collector reads, environment map, confirmed casebook, archived cases of the team via `memory_search` | evidence, hypotheses, conclusion, follow-up Investigator request, proposals (alert-rule suggestion) | report with citations |
| Limier | mission requested by Investigator when loop finds nothing or lacks data, or by a human | case evidence, widened source reads, environment map, casebook (all statuses) | evidence, learned entries (correlation link, casebook alias), proposals (label/annotation suggestion), question to human | typed result: evidence ids + proposed links with confidence |
| Discovery | admin action or schedule | source read tools, sampled source content, environment map | learned entries (entity, alias, relation), proposals (label/annotation suggestion) | map summary |
| Superintendent | schedule | platform statistics, read-only, aggregates only at platform level | proposals | proposals with justification |

Each component crate owns its system prompt, role-specific internal tools, declaration, and typed output.
Lead tools belong to Investigator.
Declaration includes allowed tool kit, record kinds, and default budget.
A component exposes one entry point used by the precinct engine.

Analyst pipeline:

- Analyst is a pipeline, not a free tool loop.
- It implements `skills/alert-triage`, `skills/evidence-summarizer`, and
  `skills/incident-analysis`.
- Pipeline stages:
  1. Triage groups incoming alerts by fingerprint into one case per group, computes a
     deterministic score, and uses a small model to rank.
  2. Collectors run a fixed set of read tool calls per alert kind through the tool gateway.
  3. A small model summarizes each source.
  4. One analysis call with the best model produces hypotheses with citations and
     `would_confirm` checks.
- If the analysis has gaps (unconfirmed hypotheses), precinct queues a follow-up Investigator
  mission on the same case.
- The follow-up is a new top-level mission, not a child.
- The depth-1 rule of nested missions is unchanged.
- One follow-up per case per alert batch.

## 9. Mission engine

- One generic loop in precinct runs every component.
- Loop handles model turn, tool calls, budget check, final call without tools on exhaustion, and
  replay from steps log after crash.
- Components plug in through a `Component` trait with five implementations, one per component
  crate.
- Trait methods: `declaration()`, `system_prompt()`, `prepare(&mut Mandate)`,
  `handle_internal_tool(&mut Mandate, name, args) -> String`, `finish(&mut Mandate, text) -> Output`.
- `prepare` is a default no-op.
- It lets a component start with deterministic calls before the model turn.
- Analyst uses it for triage, collectors, and source summaries.
- The Analyst pipeline is its own code in `prepare`, `handle_internal_tool`, and `finish`.
- A trait is justified by five implementations.
- Missions run as jobs on the existing queue (`store::jobs`, lease and heartbeat as today).
- Replay compatibility: step kinds, tool names, and stored budget JSON keep current shapes.
- Runs created before extraction display and resume unchanged.

## 10. Missions between components

- Components never call each other.
- Investigator asks for a Limier mission through internal tool `request_limier(question, focus)`.
- Precinct creates a child run with column `parent_run_id` on the same case.
- Child has Limier's own mandate, prompt, and budget.
- Limier never sees Investigator's messages.
- Limier gets the case: evidence list, leads, and the question it was asked.
- Parent waits: child runs inside the same job.
- Child typed result returns as the tool result of `request_limier`.
- Result is evidence ids and proposed links, rendered compactly.
- Child cannot request another mission; depth 1.
- A question the Limier asks the human puts the child run in `waiting_for_input`; the parent waits
  with it and resumes when the child ends.
- Cost: child usage is recorded against its own run and summed on the case.
- Analyst asks for a follow-up Investigator mission on the same case when the analysis has
  unconfirmed hypotheses.
- Precinct creates a top-level run on the same case, not a child run.
- The follow-up has Investigator's own mandate, prompt, and budget.
- One follow-up per case per alert batch.
- The depth-1 rule for nested missions is unchanged.

## 11. Learned entries and approval queue

Learned knowledge follows the rule the environment map already applies to aliases:

- A learned entry is stored at once with status `learned` and is usable at once by every mission
  of its team.
- Prompts and UI flag it as not checked by a human; a confirmed entry carries no flag.
- A use that works resets its miss streak; a use that fails, or a `memory_forget`, adds a miss.
- After 3 misses in a row a learned entry leaves use (status `rejected`); it stays visible in the UI
  with a badge, and the same fingerprint is not learned again.
- A confirmed entry only takes misses; a human decides whether it goes.
- A human confirms, corrects or rejects an entry where it lives (Map page, Casebook page).
- A learned entry grants no access; it only points inside sources the team already has.

The approval queue holds what is not a hint to a mission: changes a human applies elsewhere, or
platform changes.


| field | meaning |
|---|---|
| id | proposal identifier |
| kind | `label_suggestion`, `rule_suggestion`, `superintendent` |
| team | team scope |
| case_id | nullable case reference |
| run_id | producing run |
| payload | JSON validated per kind in domain |
| justification | evidence ids |
| status | `pending`, `approved`, `rejected` |
| decided_by | approver identity |
| decided_at | decision timestamp |

- Approving a `superintendent` proposal applies the platform change through the normal audited path.
- Approving a `label_suggestion` or `rule_suggestion` records the decision only: infrastructure credentials are read-only,
  so a human applies the label, tag or alert-rule change outside Basile.
- Rejecting is remembered so the same proposal is not made again.
- Fingerprint per kind.
- Team admin decides team-scoped proposals.
- Platform admin decides platform-scoped proposals.
- Decisions use `policy::can`.
- UI: Platform → Proposals (fr "Propositions").
- Badge on the case that produced proposals.
- Proposals derive from tool output and are untrusted until approved.
- An approved entry grants no access; it only points inside sources the team already has.

## 12. Migration order

Each step ships alone and tests stay green.

1. Extract `precinct` and `investigator` from `crates/server/src/detective/` with no behaviour
   change.
   Add `discovery` crate for the discovery run.
   `server` keeps HTTP (`detective/api.rs`) and wiring.
   Dependency check joins `just lint`.
2. Caches in the gateways: prompt assembly order and prefix test, source-data cache.
3. Relations in Discovery: entities and relations built from sampled source content, fuzzy name
   matching as a secondary signal, written as learned entries; separate spec.
4. Mandate refusals: record-kind scoping and per-component tool kits, with tests.
5. Archived status and Archives search, proposal table, approval API, and UI; Discovery label and
   tag suggestions.
6. Analysis desk and analyst crate (pipeline from `skills/`), including recurring-alert analysis
   and alert-rule fix suggestions.
7. Limier crate and `request_limier`; separate spec for prompts and search strategy.
8. Tool gateway additions: `jq` parameter on `evidence_search`, run in an isolated worker process.
9. Superintendent crate.

## 13. Testing

- Dependency check fails when a component crate lists store, connectors, server, or another
  component.
- Extraction: `crates/server/tests/detective.rs` passes unchanged.
- Mandate: a tool outside the kit is refused with a step.
- Mandate: a write outside declared kinds is refused with a step.
- Missions: the child run has its own budget.
- Missions: the child never receives the parent's messages.
- Missions: depth 2 is refused.
- Missions: an Analyst follow-up is a top-level run and one per case per alert batch.
- Case: an archived case refuses writes and reopen.
- Case: `memory_search` returns archived cases of the team only.
- Caches: two turns of a mission and two missions of the same component and team produce a
  byte-identical prefix.
- Caches: a cache hit after permission removal is refused.
- Approval: pending proposals change nothing.
- Approval: approval applies through the audited path.
- Approval: rejection blocks the same fingerprint.
- Learned: an entry is usable at once and flagged as not checked in the prompt.
- Learned: 3 misses in a row take it out of use; the same fingerprint is not learned again.

## 14. Security claims for SECURITY.md

- A component cannot reach the database or a connector; dependency check.
- A component cannot use a tool or write a record outside its mandate; mandate tests.
- Learned data is flagged as not checked until a human confirms it, grants no access, and leaves use
  after 3 misses in a row; learned-entry tests.
- A proposal changes nothing until a human approves it; approval tests.
- A cache hit never bypasses access control; cache tests.
- Not protected: a bug inside precinct bypasses every mandate. Precinct is the trusted computing
  base and is reviewed as such.

## 15. Out of scope, with reason

- Separate processes per component: one binary is enough; the boundary is the crate graph. Revisit
  if a component needs another runtime.
- Team-defined components: components are code, reviewed and released.
- Components running in parallel within one case: one mission at a time per case keeps the steps
  log linear.
- Renaming the product to Basile (decided 2026-11-12): a separate change, done before or after migration step 1.
