# Precinct: a core and independent components

Status: draft, pending review.

Supersedes: brain design (`2026-11-10-brain-design.md`) section 4 (architecture) and the role table of section 6.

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
| Component | a crate implementing one role: Investigator (UI fr "Enquêteur"), Limier, Discovery, Superintendent |
| Mission | one execution of a component on a case or on the platform, equal to one run row, with its own context, budget, and mandate |
| Mandate | the capability object precinct builds for one mission; the only handle a component gets |
| Proposal | a durable change suggested by a component, pending human approval: casebook entry, correlation link, label/annotation suggestion, map update |

## 3. Crates and dependency rule

| crate | role | may depend on |
|---|---|---|
| domain | pure types and `policy::can` | no internal crate |
| forensics | pure lab: digest, templates, embedded JSON | none |
| store | Postgres persistence | domain |
| connectors | LLM and MCP clients | none internal |
| precinct | mandate, tool gateway, model gateway, mission engine, job worker, approval queue | domain, forensics, store, connectors |
| investigator | Investigator component | domain, forensics, precinct only |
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
  the gateway and are not counted as tool calls.
- **Model gateway.** The model the platform admin configured for this component, prompt-cache-stable
  request assembly, one usage ledger row per model call (component, model, input, output and cached
  tokens), and the token and wall-time budget. The component never sees a provider, a URL or a key.
- **Scoped writes.** A component writes only the record kinds its declaration lists (table below);
  any other write is refused with a `rejected` step.
- **Shared plumbing.** Steps log and streaming, a cancellation flag checked between steps, audit
  events.

Budget: tool calls (source calls only), tokens, wall time. No step limit.

| component | allowed writes |
|---|---|
| Investigator | evidence, leads, conclusion, mission request for Limier, question to human |
| Limier | evidence, proposals, question to human |
| Discovery | proposals |
| Superintendent | proposals |

## 5. Components

| component | trigger | reads | writes | model output |
|---|---|---|---|---|
| Investigator | user question or follow-up on a case | case, evidence, leads, environment map, confirmed casebook | evidence, leads (add/update/link/admit), conclusion, mission request for Limier, question to human | conclusion with citations |
| Limier | mission requested by Investigator when loop finds nothing or lacks data, or by a human | case evidence, widened source reads, environment map, casebook (all statuses) | evidence, proposals (correlation link, casebook alias, label/annotation suggestion), question to human | typed result: evidence ids + proposed links with confidence |
| Discovery | admin action or schedule | source read tools | proposals (environment map update) | map summary |
| Superintendent | schedule | platform statistics, read-only, aggregates only at platform level | proposals | proposals with justification |

Each component crate owns its system prompt, role-specific internal tools, declaration, and typed output.
Lead tools belong to Investigator.
Declaration includes allowed tool kit, record kinds, and default budget.
A component exposes one entry point used by the precinct engine.

## 6. Mission engine

- One generic loop in precinct runs every component.
- Loop handles model turn, tool calls, budget check, final call without tools on exhaustion, and replay from steps log after crash.
- Components plug in through a `Component` trait with four implementations, one per component crate.
- Trait methods: `declaration()`, `system_prompt()`, `handle_internal_tool(&mut Mandate, name, args) -> String`, `finish(&mut Mandate, text) -> Output`.
- A trait is justified by four implementations.
- Missions run as jobs on the existing queue (`store::jobs`, lease and heartbeat as today).
- Replay compatibility: step kinds, tool names, and stored budget JSON keep current shapes.
- Runs created before extraction display and resume unchanged.

## 7. Missions between components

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

## 8. Approval queue

| field | meaning |
|---|---|
| id | proposal identifier |
| kind | `casebook_entry`, `correlation`, `label_suggestion`, `map_update`, `superintendent` |
| team | team scope |
| case_id | nullable case reference |
| run_id | producing run |
| payload | JSON validated per kind in domain |
| justification | evidence ids |
| status | `pending`, `approved`, `rejected` |
| decided_by | approver identity |
| decided_at | decision timestamp |

- Approving applies the change through the normal audited path.
- Rejecting is remembered so the same proposal is not made again.
- Fingerprint per kind.
- Team admin decides team-scoped proposals.
- Platform admin decides platform-scoped proposals.
- Decisions use `policy::can`.
- UI: Platform → Proposals (fr "Propositions").
- Badge on the case that produced proposals.
- Proposals derive from tool output and are untrusted until approved.
- An approved entry grants no access; it only points inside sources the team already has.

## 9. Migration order

Each step ships alone and tests stay green.

1. Extract `precinct` and `investigator` from `crates/server/src/detective/` with no behaviour change.
   Add `discovery` crate for the discovery run.
   `server` keeps HTTP (`detective/api.rs`) and wiring.
   Dependency check joins `just lint`.
2. Mandate refusals: record-kind scoping and per-component tool kits, with tests.
3. `proposal` table, approval API, and UI.
4. Limier crate and `request_limier`; separate spec for prompts and search strategy.
5. Tool gateway additions: `jq` parameter on `evidence_search`, run in an isolated worker process.
6. Superintendent crate.

## 10. Testing

- Dependency check fails when a component crate lists store, connectors, server, or another component.
- Extraction: `crates/server/tests/detective.rs` passes unchanged.
- Mandate: a tool outside the kit is refused with a step.
- Mandate: a write outside declared kinds is refused with a step.
- Missions: the child run has its own budget.
- Missions: the child never receives the parent's messages.
- Missions: depth 2 is refused.
- Approval: pending proposals change nothing.
- Approval: approval applies through the audited path.
- Approval: rejection blocks the same fingerprint.

## 11. Security claims for SECURITY.md

- A component cannot reach the database or a connector; dependency check.
- A component cannot use a tool or write a record outside its mandate; mandate tests.
- Learned data reaches durable storage only after human approval; approval tests.
- Not protected: a bug inside precinct bypasses every mandate. Precinct is the trusted computing
  base and is reviewed as such.

## 12. Out of scope, with reason

- Separate processes per component: one binary is enough; the boundary is the crate graph. Revisit
  if a component needs another runtime.
- Team-defined components: components are code, reviewed and released.
- Components running in parallel within one case: one mission at a time per case keeps the steps log linear.
