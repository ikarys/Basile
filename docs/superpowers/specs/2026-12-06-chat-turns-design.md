# Chat turns: the smallest useful step per message

Status: approved in conversation on 2026-12-06.

## 1. Problem

Every first message of a conversation runs the whole investigation: a plan call, a broad fetch
over every enabled source, then several synthesis calls. Measured on the dev database (12 first
turns, 2026-11-15): 84 to 198 s and 30 000 to 99 000 tokens per turn. The fetch itself took under
20 s in 11 of 12 runs; the time goes to model calls (plan 8 to 70 s, synthesis 30 to 160 s).

Real questions the operator asks are of three shapes, and none needs the full sweep first:

- a fact: "what is the egress IP of service X?", "is database Y backed up?";
- a targeted problem: "many RabbitMQ errors in the logs, what can we do?";
- a vague problem that lacks the app, the database, the error or the time: "an app in AKS
  cannot reach its database".

Only a real incident ("GitLab returns 500s now and then, why?") is worth the full cycle, and
even then the operator should decide.

## 2. Behaviour

One page, two actions:

| Action | What runs |
|---|---|
| Send (first message or follow-up) | A chat turn: the tool loop, no plan, no broad fetch. |
| Full analysis (first message or follow-up) | The pipeline as today: plan, fetch, synthesis. |
| Alert | Unchanged: the pipeline. |

In a chat turn the model's first reply is already the action:

- text with no tool call: a question to the operator when a fact it needs is missing, or the
  answer when the conversation already holds it;
- targeted calls through the source catalog (`mcp_call`), then the answer; results are stored
  as evidence, so later turns work on them;
- a suggestion to run the full analysis when the problem needs more than a few queries. It
  cannot start it.

A full-analysis follow-up plans again with the earlier exchanges as context; it no longer reuses
the earlier plan. `limier_fetch` stays a tool of full runs only.

The "Dig deeper" button and the evidence-only follow-up go away: a chat turn decides by itself
whether it needs a targeted fetch.

## 3. Changes

- Store: the run's question step carries `chat: true` for a chat turn, replacing
  `evidence_only`. Absent means the pipeline, so alerts, hand-overs and old runs keep their
  behaviour.
- API: `POST /api/cases` and `POST /api/cases/{id}/runs` take `full: bool` (default false); the
  follow-up's `dig` is removed.
- Budget: a chat turn's budget is the platform budget capped at 8 tool calls and 120 s
  (`Budget::chat`). On exhaustion the engine's wrap-up answers with what it has.
- Engine (`precinct`): a chat turn skips the plan and stays on the tool loop, with the
  engine's chat instructions appended to the system prompt after the source catalog, so the
  cached prefix is unchanged. The earlier-plan reuse is removed.
- Prompts: the investigator's follow-up rule points to the full analysis instead of digging.
- UI: "Dig deeper" becomes "Full analysis", shown from the first message.

Out of scope: a result cache (the case's evidence already plays that role), removing data from
a conversation (evidence rejection exists), and connectors (sub-project 2: MCP-only catalogue).

## 4. Verification

- Backend tests: a chat turn records no plan, fetch or brief step and offers the source tools;
  a full turn plans and fetches as today; a full follow-up plans again; the chat budget caps a
  larger platform budget.
- Real runs, before and after, on the five questions above: wall time, model calls, tokens.
  Target: 2 to 4 model calls per chat turn.
