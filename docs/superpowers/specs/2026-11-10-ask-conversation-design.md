# Ask as a conversation (sub-project 2a)

Status: approved in conversation on 2026-11-10, pending review of this document.
Parent: `2026-11-10-brain-design.md`. Investigations (evidence admission, leads, confidence,
conclusion, playbooks) are sub-project 2b and are out of scope here.

## 1. Purpose

Ask today opens a case, runs the agent once and shows a static report: status, budget bars, a
step list that repeats the answer, and an evidence list. Users want an exchange instead: ask,
read the answer, follow up. Ask becomes a chat, with a right-hand panel for the sources the
user lets the agent query, what it consulted, and a timeline.

Success: a user asks "do you have access to Grafana?" with no connector enabled and gets a plain
answer that no source is enabled; turns Grafana on, follows up, and the agent queries Grafana
with the first exchange still in context; every citation in an answer opens the source behind it.

## 2. Scope

In:

- Follow-up turns on an existing conversation, with the earlier turns in the model's context.
- A per-turn choice of connectors (MCP servers), none by default, re-checked by the server.
- A chat page with a right rail: Connectors, Sources, Timeline.
- Markdown rendering of answers, with citations as links to sources.

Out (2b or later): accepting or rejecting evidence, leads, confidence, exhibits, notes, playbooks,
"open an investigation" from a conversation, per-tool choice by the user (tool toggles stay an
admin setting), conversation renaming or deletion, context compaction.

## 3. Vocabulary in this sub-project

| UI term | Stored as |
|---|---|
| Conversation | `case` |
| Turn | `run` (one case has one or more runs) |
| Source (what the agent consulted) | `evidence` row, `admission` left at its default |
| Connector | an MCP server (`state.mcp` entry), identified by its `id` |

The UI says "conversation" and "source" in Ask; "case" and "evidence" stay the code names so 2b
can build the investigation on the same tables.

## 4. Data

No migration.

- The question of each turn is already the run's first step (`kind = "question"`). Its payload
  gains `connectors`: the sorted list of connector ids chosen for that turn. `case.question`
  stays the first question and is the conversation's title in History.
- `run.toolset` already snapshots the tools of each turn.
- `evidence.run_id` already ties a source to its turn.

## 5. Connectors

### Available connectors

`GET /api/teams/{team_id}/connectors` returns `[{ id, name }]`: the MCP servers for which the
team has a policy layer and whose effective tool set is not empty, computed exactly as
`snapshot_toolset` does, without calling the servers. Requires `Action::RunTool` on the team.
Sorted by `name`.

### Choice per turn

Opening a conversation and following up both take `connectors: [string]`.

- Empty is valid and is the default in the UI.
- Duplicates are ignored. More entries than configured servers, or any id not in the available
  set for the case's team, is `400 connector_not_allowed`; nothing is stored or queued
  (broken access control, excessive agency).
- The run's toolset is `snapshot_toolset(state, team_id, &connectors)`: the existing computation
  restricted to the chosen servers. The worker keeps re-checking every call against the run's
  toolset, so a tool outside it is still rejected at call time.
- With an empty toolset, no `tools` are sent to the model, and the turn's question message states
  that no source is enabled (see Context and prompt cache).

The choice can change between turns; it applies to the next turn. The UI starts a follow-up with
the previous turn's choice.

## 6. Turns

### Opening

`POST /api/cases { team_id, question, connectors }` keeps its current behaviour and adds the
connector check and the `connectors` field in the question step.

### Following up

`POST /api/cases/{id}/runs { question, connectors }`:

1. Load the case (404 if unknown), require `Action::RunTool` on the case's own team (403 and an
   audit row otherwise; never a team named by the client).
2. Validate the question (1 to 4 000 characters, trimmed) and the connectors.
3. In one transaction: lock the case row (`SELECT … FOR UPDATE`), refuse with
   `409 run_in_progress` if its latest run is not terminal, create the run with its question
   step, enqueue the job, audit `case.follow_up` without the question text. Returns `{ run_id }`.

`ApiError` gains the codes `connector_not_allowed` and `run_in_progress`; `AuditAction` gains
`CaseFollowUp` (`case.follow_up`).

### Context and prompt cache

Each follow-up resends the conversation, so the request is laid out to keep the provider's prompt
cache (and vLLM's prefix cache) hitting: what the model saw in turn N must be a byte-identical
prefix of turn N+1's request.

- Messages are `prompt::messages` over the steps of every run of the case, oldest first, the
  current run last. An earlier turn is replayed exactly as the model saw it, its final answer
  included (it is already an `assistant` step). Turn N+1's request is then turn N's last request
  plus that answer plus the new question, and only the new part is uncached.
- A cancelled or failed run can end on tool calls with no result, which the chat API rejects:
  each such call gets a `tool` message `Not run: the turn ended before this call.` right after
  its assistant message. Deterministic, so it replays identically.
- The system prompt is the same constant for every turn. Per-turn facts go in the turn's question
  message instead, built from its stored step: `Sources enabled for this turn: grafana, loki.` or,
  with none, `No source is enabled for this turn: if the question needs data from a system, say
  so and that sources can be enabled in the Connectors panel.` A system prompt that changed with
  the choice would invalidate the whole cache.
- Tools come before messages in the cached prefix, so changing the connectors between turns costs
  one full miss; keeping them hits. The UI starts a follow-up with the previous turn's choice, and
  the tool list is sorted by name so the same choice serializes identically.
- The token budget counts `prompt − cached + completion`: cached input is a fraction of the price,
  and counting it in full would make a long conversation exhaust every turn's budget on history.
  A provider that does not report cached tokens counts everything, as today.
- Citations may name any evidence of the case, from any turn; the existing citation check already
  scopes to the case.

`ponytail:` the whole conversation is replayed each turn, bounded only by the context window and
the per-run budget; compaction (brain spec §14) is added when long conversations hit them, and it
will break the cache once at the compaction point by design.

Each turn has its own budget (`Budget::DEFAULT`). Cancel (`POST /api/cases/{id}/cancel`) applies
to the latest run.

### Reading

`GET /api/cases/{id}` returns the case, `runs` (oldest first; each with `id`, `status`, `used`,
`budget`, `conclusion`, `unsupported_citations`, `created_at` and its filtered `steps`) and
`evidence` (each with its `run_id`). This replaces the single `run` and `steps` fields; the web UI
is the only client. `visible_keys("question")` becomes `["text", "connectors"]`.

`GET /api/cases/{id}/events?run=<run_id>` streams the steps of that run; the run must belong to
the case (404 otherwise). Without `run`, the latest run is streamed, as today. `Last-Event-ID`
stays a step sequence within that run. After a follow-up, the client opens a new stream on the
new run id.

## 7. Web UI

### Routes

- `/ask`: a new conversation (empty thread, composer, rail). Sending creates the case and moves to
  `/cases/{id}` without a page reload.
- `/cases/{id}`: the conversation. `Case.tsx` and `Ask.tsx` are replaced by `Conversation.tsx`,
  which `/ask` renders with no case.
- History keeps listing conversations by their first question.

### Thread

- User messages and agent answers alternate. Answers are rendered markdown.
- Under each answer, one collapsible line: tools called, duration, tokens. Expanding it shows the
  calls of that turn (name, arguments, outcome). The budget bars and the separate step list go.
- Citations `[E-n]` render as a small link labelled with the source's position in the
  conversation (`1`, `2`, …); clicking opens the Sources tab on that source. A citation the server
  marked unsupported renders as plain text with a warning style.
- While a turn runs: its steps arrive live as a progress line ("querying grafana…"), the composer
  is disabled and shows Stop. A failed or cancelled turn shows its state in place of an answer;
  the user can follow up anyway.
- The composer sits at the bottom; on `/ask` with more than one askable team, a team picker sits
  above it and is fixed once the conversation exists.

### Right rail

The rail is a platform component, not an Ask one: `web/src/SideRail.tsx` exports `SideRail`,
which every page that needs side panels uses, so the concept and the rendering are the same
everywhere. It knows nothing about cases.

- Props: `tabs: { id, label, icon, content, badge? }[]` (`badge` an optional count shown on the
  rail), `open: string | null`, `onOpenChange(id | null)`. The page owns the open state, so it can
  open a tab from elsewhere (a citation opening Sources).
- It renders the rail, the panel header (tab icon, title, close button) and the panel body; the
  page renders only each tab's content. Sections inside a panel use an exported
  `RailSection` (title, optional count, collapsible), so panels look alike.
- Keyboard: the rail is a `tablist` with arrow-key navigation, the panel is its `tabpanel`,
  Escape closes the panel and returns focus to the tab.

A vertical icon rail on the right edge with three tabs, each icon above its label: Connectors,
Sources, Timeline. Clicking a tab opens its panel to the left of the rail; the active tab has the
signal-colour left bar and a tinted background; clicking it again or the panel's close button
closes the panel, the rail stays. The panel header shows the tab icon and title. Default: the
Connectors panel open on `/ask`, closed on an existing conversation. Below `lg`, the panel
overlays the thread instead of pushing it.

- **Connectors**: one switch per available connector, all off on a new conversation, the previous
  turn's choice on a follow-up. Empty state: "No connector is available to this team" with, for a
  team admin, a link to MCP tools.
- **Sources**: grouped by turn (the turn's question as group title), each source shows its number,
  connector, tool, arguments, the compact preview, and "View raw" which loads
  `GET /api/evidence/{id}`.
- **Timeline**: one entry per event, timestamped: question asked (with the connectors on), tool
  called, tool failed or rejected, answer given, turn cancelled or failed.

Palette, type and spacing follow `web/src/index.css`; no new colours.

### Markdown

`react-markdown` with `skipHtml` and no `rehype-raw`, so HTML in model output is dropped, never parsed
(cross-site scripting). Images are not rendered (`img` disallowed) so an answer cannot make the
browser fetch an attacker-chosen URL (data exfiltration). Links open in a new tab with
`rel="noopener noreferrer"`. The package is checked on the npm registry and taken at its current
version; the check is noted in the commit.

### i18n

Every new string in `en.ts` and `fr.ts`; the two new error codes translated.

## 8. Security

| Class | Defence | Test |
|---|---|---|
| Broken access control | Connector ids checked against the case team's available set | Open and follow-up with a connector outside the set: 400 `connector_not_allowed`, no run, no job |
| Broken object-level authorization | Follow-up authorizes on the loaded case's team | Follow-up on another team's case: 403 and an audit row |
| Excessive agency | Empty choice gives an empty toolset; per-call recheck unchanged | Run with no connector: the model request carries no tools |
| Race / double submit | Row lock and latest-run check in one transaction | Follow-up while a run is active: 409 `run_in_progress`, one run only |
| Stream confusion | `run` parameter must belong to the case | Events with another case's run id: 404 |
| Cross-site scripting, exfiltration via images | `react-markdown` without raw HTML, `img` disallowed | No web test runner exists; the claim is verified by the component configuration and a manual check recorded in the plan's final review |

The question text is never logged or audited; this sub-project adds no new place where it could
be.

## 9. Testing

- `store`: runs of a case in creation order; latest-run lookup unchanged.
- `server` unit (`prompt`): turn 1's last request messages plus its answer are a byte-identical
  prefix of turn 2's; an orphan tool call is closed; the system prompt does not depend on the
  connectors; the budget counts uncached tokens.
- `server` unit: `snapshot_toolset` restricted to the chosen connectors; empty choice gives no
  specs.
- `server` HTTP (LLM and MCP stubs): the table in section 8; a follow-up's model request contains
  the first question and answer; `GET /api/cases/{id}` returns both runs with their steps;
  `GET /api/teams/{id}/connectors` lists only servers with a non-empty effective set and needs
  `RunTool`.
- Web: `npm run typecheck` and `npm run build`; a manual pass on the scenario of section 1.
