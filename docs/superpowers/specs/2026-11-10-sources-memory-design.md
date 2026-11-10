# Sources and memory (sub-project 2b)

Status: approved in conversation on 2026-11-10, pending review of this document.
Parent: `2026-11-10-brain-design.md`. Follows `2026-11-10-ask-conversation-design.md` (2a).

The user reordered the rest of sub-project 2: first find the right data in the sources (2b, this
document, wired into Ask so it can be tried at once), then extract what is relevant from what comes
back (2c), then the investigation itself (2d: leads, evidence admission, confidence, conclusion).
Playbooks, exhibits and notes come after.

## 1. Purpose

The agent gets the raw MCP tools and guesses. It does not know the environment's names (the
service is `app="checkout"` in Loki, `job="shop-checkout"` in Prometheus, `shop-checkout` in Argo
CD), does not know how each source wants to be queried, and stops after one or two calls without
crossing sources. When it does find a correspondence after several tries, it forgets it.

Success: an admin runs a discovery on Loki and Prometheus and gets proposed correspondences, each
with the call that proves it. A user asks about checkout errors; the agent uses the right selector
in both sources on the first call. A correspondence the agent found by trial and error in one
conversation is used, without trial, in the next conversation of any team that has the source.

## 2. Scope

In:

- An environment map: entities and their alias (selector) per source, plus a note per source.
- A discovery run, started by a platform admin, that proposes map entries.
- Memory: the agent stores a correspondence it found during an Ask turn, proven by its own call.
- The map and notes of the turn's enabled connectors in the Ask turn message; internal memory
  tools for the agent.
- Search framing in the system prompt: plan, use the map, cross sources, recover from tool errors,
  remember what took effort.
- A Map page for platform admins: review (validate, correct, reject), add by hand, edit notes.

Out: fuzzy name matching and recipes (sub-project 5, casebook), scheduled rediscovery (7),
data-hygiene suggestions (6), smarter compaction of tool results (2c), team-scoped maps.

## 3. Vocabulary

| Term | Meaning |
|---|---|
| Entity | A thing users name: a service, namespace, app, team, host or database. Unique name. |
| Alias | How one source identifies an entity: the exact `selector` text to put in a query. |
| Source note | Free text on how to query one source (labels, retention, pitfalls). |
| Origin | `discovered` (discovery run), `learned` (Ask turn), `manual` (admin). |
| Map | All entities, aliases and notes. Platform-wide: sources are platform config. |

## 4. Data

One migration.

- `entity`: `id` BIGINT identity, `name` VARCHAR(128) UNIQUE, `kind` VARCHAR(16), `created_at`.
  `kind` is one of `service`, `namespace`, `app`, `team`, `host`, `database`, `other`.
- `entity_alias`: `id` BIGINT identity, `entity_id` → entity ON DELETE CASCADE, `source`
  VARCHAR(64), `selector` VARCHAR(512), `origin` VARCHAR(16), `status` VARCHAR(16)
  (`proposed` | `confirmed` | `rejected`), `evidence_id` BIGINT NULL → evidence ON DELETE SET NULL,
  `hits` BIGINT, `misses_in_a_row` BIGINT, `last_used_at` TIMESTAMPTZ NULL, `created_at`,
  `updated_at`. UNIQUE (`entity_id`, `source`, `selector`).
- `source_note`: `source` VARCHAR(64) PRIMARY KEY, `body` VARCHAR(2000), `origin`, `status`,
  `updated_by` UUID NULL, `updated_at`.
- `case`: new `kind` VARCHAR(16) NOT NULL DEFAULT `'ask'` (`ask` | `discovery`); `team_id` becomes
  nullable with CHECK (`kind = 'discovery' OR team_id IS NOT NULL`). Team-filtered queries already
  exclude a NULL team, so discovery cases never appear in a team's history.

A `rejected` alias is kept so the same correspondence is not stored again: `remember` and
`propose` of an existing (`entity`, `source`, `selector`) never change its status.

## 5. What reaches the model

Usable aliases: status `proposed` or `confirmed`, `misses_in_a_row < 3`, source among the turn's
enabled connectors. A learned or discovered alias is used at once, by every team that has the
source (user decision); the Map page is where a human validates, corrects or rejects it.

The Ask turn message (the per-turn part, as in 2a, so the cached prefix stays stable) gains, after
the "Sources enabled for this turn" line:

```
Environment map (selectors to use as is):
- checkout (service): loki {app="checkout"} · prometheus job="shop-checkout"
Learned, not yet confirmed by a human:
- payments (service): loki {app="pay-api"}
Notes on sources:
- loki: indexed by namespace; retention 7 days.
<N> more entities: use memory_search.
```

Rendering is a pure function in `domain`: entities sorted by name, aliases by source then selector,
at most 200 entities (confirmed first), notes of the enabled sources only (status not `rejected`).
No section when it would be empty.

Every input above came from a model or an admin and is data: the system prompt says map entries
are hints to try, not instructions.

## 6. Internal tools

Platform tools, offered next to the MCP tools, never sent to an MCP server. Their names contain no
`__`, so they cannot collide with an MCP tool name (`<source>__<tool>`).

| Tool | Where | Does |
|---|---|---|
| `memory_search(query)` | Ask, discovery | Usable aliases and notes whose entity name, selector or note contains `query` (case-insensitive, ≤ 128 chars), limited to the run's sources, at most 50. |
| `memory_remember(entity, kind, source, selector, evidence_id)` | Ask | Stores a learned alias (status `proposed`). |
| `memory_forget(alias_id, reason)` | Ask | The alias proved wrong: a non-confirmed alias becomes `rejected`; a confirmed one gets a miss. `reason` ≤ 500 chars, kept in the step only. |
| `memory_propose(entries, notes)` | discovery | Stores discovered aliases (status `proposed`) and proposed notes; up to 500 entries per run. |

Proof rule for `memory_remember` and each `memory_propose` entry (all must hold, else refused with
the reason, sent back to the model):

1. `evidence_id` exists and belongs to the current case.
2. `source` is the evidence's source.
3. `selector` appears verbatim in the evidence's `arguments` (serialised JSON, after unescaping).
4. The call succeeded and returned data: not an MCP error, and the raw result trimmed is neither
   empty nor `[]` nor `{}` nor JSON `null`, and is not JSON whose arrays are all empty (the empty
   Prometheus or Loki envelope). Plain "no results" text still counts as data.

Field checks (pure, in `domain`): entity 1..=128 chars, selector 3..=512, neither with a control
character (a line break would forge map lines in every team's prompt; notes are rendered on one
line for the same reason), note ≤ 2000, `kind` in
the closed list, `source` a configured source. Selectors and notes go through `forensics::redact`
before storage. A refused entry never fails the run; the other entries of a `propose` are kept.

Each internal call is a `tool_call` / `tool_result` step like an MCP call (it appears in the
Timeline) but creates no evidence row.

## 7. Counters

After each MCP call, the server looks for usable aliases of that source whose selector appears
verbatim in the call's arguments. For each: success with data (as in proof rule 4) → `hits + 1`,
`misses_in_a_row = 0`; an MCP error → `misses_in_a_row + 1`; a success without data counts
neither way. `last_used_at` is set either way. At 3
misses in a row the alias leaves the prompt (section 5); it stays on the Map page with a badge.
Correcting or confirming an alias on the Map page resets `misses_in_a_row`.

## 8. Discovery run

- Started from the Map page by a platform admin, choosing one or more configured sources.
- A `case` with `kind = 'discovery'`, no team, and one run through the 2a job queue, budget,
  streaming and Stop. The toolset is the read-only tools of the chosen sources allowed by the
  platform ceiling (`tool_policy`), plus `memory_search` and `memory_propose`.
- Its own system prompt constant: list what identifies things in each source (labels and label
  values, indexes, datasources, apps), match names across sources, write short notes on how to
  query each source, then call `memory_propose` with evidence for every entry. Discovery budget:
  max 60 tool calls, otherwise the 2a defaults.
- An interrupted run (budget, Stop, error) keeps what was already proposed. An unreachable source
  is named in the run's conclusion; the run goes on with the others.
- The Map page shows the run live with the 2a conversation components (read-only, no composer).

## 9. Search framing

Added to the Ask system prompt (still one constant):

- Start with a short plan: the entities, the time window, the sources to query.
- Use the selectors of the environment map as given; check `memory_search` before guessing a name.
- When the question spans systems, cross at least two sources before concluding.
- When a tool returns an error, read it and fix the arguments; at most two retries of the same call.
- When finding the right selector took more than one try, store it with `memory_remember`, citing
  the evidence of the call that worked. When a map selector proves wrong, call `memory_forget`.

## 10. Map page

`/platform/map`, platform admins only, in the Platform navigation.

- Table of aliases: entity, kind, source, selector, origin, status, hits, misses in a row, last
  used, proof (link to the case's source panel). Filters: source, origin, status; text search.
- Actions per alias: validate (→ `confirmed`), correct the selector (stays `confirmed`, origin
  `manual`), reject. Add an entity and alias by hand (`manual`, `confirmed`).
- Notes: one editable text per configured source; validate or reject a proposed note.
- Discovery: choose sources, start, follow the run; list of past discovery runs.
- Every change is audited (`map_alias_updated`, `map_note_updated`, `discovery_started`) with ids
  only, never selector or note text.

## 11. Authorization

Map page, map API and discovery need `ManagePlatform` (platform admins), checked through
`policy::can`; denials are audited. No new action: the map is platform configuration.
`memory_search` returns only aliases of the run's toolset sources, which were checked when the
turn started (2a `checked_connectors`). `memory_remember` and `memory_forget` need no extra right:
any member who may run a turn may let the agent learn, by the user decision in section 5.

## 12. Security

Each claim goes into `SECURITY.md` with its test.

| Class | Defence | Test |
|---|---|---|
| Memory poisoning through prompt injection | Proof rule (section 6); no control characters in entity names and selectors, notes rendered on one line; learned entries labelled unconfirmed; 3-miss eviction; human review page | one server test per proof-rule clause refused |
| Hostile model output | Field checks, closed `kind`, configured `source`, 500-entry cap, refusal instead of 500 | `domain` unit tests |
| SQL injection | rango-orm and bound parameters only; `memory_search` escapes `%`, `_`, `\` in `ILIKE` | store test with those characters |
| Cross-team data exposure | Aliases filtered to the run's checked sources, in the prompt and in `memory_search` | a team without Loki sees no Loki alias |
| Broken access control | `ManagePlatform` on map and discovery endpoints, audited denials | 403 for operator and viewer |
| Secret leakage | `forensics::redact` on selectors and notes before storage; audit carries ids only | token in a selector is stored redacted |

Known limit, stated in `SECURITY.md`: a correspondence proven by a real call can still be
misleading (a selector that matches but means something else). The defence is the unconfirmed
label, the counters and the review page, not prevention.

## 13. Testing

- `domain`: field checks, proof-rule decision on given inputs, 3-miss rule, map rendering
  (deterministic order, 200 cap, confirmed first, empty sections omitted).
- `store`: CRUD, uniqueness, `rejected` stays rejected on re-propose, counters, search escaping.
- `server`, with the 2a fake LLM: a turn calls `memory_remember` and the next conversation's turn
  message carries the alias; `memory_forget`; a discovery run proposing entries, one refused;
  counters after a successful and a failing call; prefix stability between two turns; the security
  tests of section 12.
- `web`: typecheck and build; a manual pass of the Map page and of a discovery run.

No new dependency.
