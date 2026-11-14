# Limier: plan, fetch, reduce, synthesise

Status: draft, pending review.

Relates to: `2026-11-12-precinct-components-design.md` (Limier is section 4's row and section 10's
mission; this spec replaces both with a pipeline that runs inside every `ask` turn), the budget
rules of `2026-11-10-ask-conversation-design.md` §6, and the proof rule of
`2026-11-12-discovery-relations-confidence-design.md`.

## 1. Purpose

An `ask` turn is today a free tool loop: the model picks a tool, guesses its arguments, reads the
digest, and starts again. Measured on the reference question (case `8d27cc6c`, run `d9d8baf8`,
"il y a eu un souci de backup avec kopia la nuit du 12"):

| measure | value |
|---|---|
| source tool calls | 40 (the cap) |
| tool errors | 15, all guessed syntax or arguments (`query param is required`, `step has wrong type`, LogsQL `missing ':'`, `state=kopia`) |
| identical failing call repeated | `victoriametrics__rules` 3 times |
| tokens | 113 000 |
| status | `budget_exhausted`, although a full conclusion was written |

The twelve latest `ask` runs used 25 to 40 calls each and hit the cap four times. The cause is
structural: the model is used for what code does better (writing queries, widening a search,
filtering results), and every one of those decisions is a model round trip that can go wrong.

Goal: the model is called only where it adds judgement. Three calls per turn at most in the
normal case: understand the question, judge the evidence, and, when needed, ask for one more
fetch. Everything between is deterministic code: testable without a model, same result every time.

Success, measured on the same question after the change (see §10):

- no tool error caused by syntax or arguments;
- at most 12 source requests, at most 3 model calls, under 40 000 tokens;
- status `succeeded`, conclusion citing evidence, naming the same facts as the human reading;
- the second run of the same question starts from the learned selectors and makes fewer requests.

## 2. Vocabulary

| term | meaning |
|---|---|
| Plan | the model's reading of the question as structured JSON: entities, window, signals, sources, keywords |
| Intent | one (entity, signal, source) triple of the plan; code turns it into requests |
| Request | one source tool call built by code from an intent |
| Adapter | the pure functions that build requests for one source kind (VictoriaMetrics, VictoriaLogs) and read their results |
| Widening | the fixed sequence of fallbacks when the exact selector returns nothing |
| Baseline | the period of the same length right before the window, used to tell incident from background |
| Brief | the reduced, cited text the model gets for synthesis |
| Round | one plan-or-fetch step followed by one model call; the budget is counted in rounds |

## 3. Pipeline

```
question ──► 1. plan (model, JSON) ──► validate (domain)
                                            │
                                            ▼
             2. fetch (Limier, code) ── adapters ── widening ── cache ── evidence ── learn
                                            │
                                            ▼
             3. reduce (forensics, code) ── templates, baseline ratios, caps ──► brief
                                            │
                                            ▼
             4. synthesise (model, tools) ──► conclusion
                     │
                     └── optional one follow-up: limier_fetch(intents) ──► 2, 3, 4 again
```

Steps 1 to 4 are one run. The old loop stays and is the fallback (§8).

## 4. Step 1: plan

One model call, no tools, with the question, the environment map rendered as today, the enabled
sources and their kinds, the current time and the user's timezone (from the browser, stored in the
question step; UTC when absent). The model answers only with:

```json
{
  "entities": [{ "name": "kopia", "kind": "service" }],
  "window": { "start": "2026-11-12T20:00:00Z", "end": "2026-11-13T06:00:00Z" },
  "signals": ["errors", "jobs", "restarts"],
  "sources": ["victoriametrics", "victorialogs"],
  "keywords": ["backup", "snapshot"],
  "unknown": []
}
```

`unknown` lists what the model could not place (a name the map does not know, a period the
question does not give); it is shown in the brief's `Limits`.

Validation is a pure function `domain::plan::check(plan, now, run_sources) -> Result<Plan, Refusal>`:

| field | rule | why |
|---|---|---|
| `entities` | 1 to 5; `check_name` on each; kind in `EntityKind` | map lookup; the name is interpolated into queries |
| `window` | RFC 3339; `start < end`; at most 7 days; `end <= now + 1h`; `start >= now - 90 days` | a wide window is a slow query on every source |
| `signals` | 1 to 5, from the enum of §5 | drives the templates |
| `sources` | subset of the run's enabled sources; at least one with an adapter | nothing outside the turn's connectors |
| `keywords` | at most 8; 2 to 40 chars; letters, digits, `-_./:` only | interpolated into LogsQL as a word filter |

A refused plan is sent back once with the refusal message; a second refusal falls back to the old
loop (§8). Names and keywords are never interpolated raw: adapters regex-escape them (§5).

Guards: **query injection** through model output (names, keywords with quotes, braces, pipes,
backslashes are refused or escaped); **source denial of service** through an unbounded window.
Tests: `domain::plan::tests::{hostile_names_are_refused, window_is_bounded, keywords_are_plain_words}`.

## 5. Step 2: fetch (Limier)

Limier is not a component crate: it has no prompt and makes no model call. It needs the tool
gateway (MCP calls, cache, evidence, map), so it is a module of `precinct`, `precinct::limier`,
with its pure parts tested without IO.

### Signals and templates

The signal enum and the request each adapter builds for it. `S` is the entity's proven selector
from the map (an alias of the same source), `N` the regex-escaped entity name, `W` the window,
`K` the keywords.

| signal | VictoriaMetrics (`query_range`, step chosen so the window has ≤ 300 points) | VictoriaLogs (`query` with `limit` 1000; `activity` uses `hits` with step = window/48) |
|---|---|---|
| `errors` | `sum by (__name__) ({__name__=~"N.*(error|fail|failed).*"})` | `S (error OR fail* OR exception OR panic OR fatal OR timeout OR "timed out" OR terminat* OR kill*)` |
| `restarts` | `kube_pod_container_status_restarts_total{pod=~"N.*"}` | `S (restart OR "Back-off" OR OOMKilled)` |
| `jobs` | `kube_job_status_failed{job_name=~"N.*"}`, `kube_job_status_succeeded{job_name=~"N.*"}`, `kube_cronjob_status_last_schedule_time{cronjob=~"N.*"}` | `S (started OR finished OR completed OR failed)` |
| `saturation` | `container_memory_working_set_bytes{pod=~"N.*"}`, `rate(container_cpu_usage_seconds_total{pod=~"N.*"}[5m])` | none |
| `availability` | `up{job=~"N.*"}`, `kube_pod_status_phase{pod=~"N.*", phase!="Running"}` | none |
| `activity` (always added) | the map alias, else `{__name__=~".*N.*"}`, raw | `S` as `hits` to prove the selector; then every message pattern of `S`, counted with its first and last time (amended 2026-11-14) |

Keywords do not filter any request: ANDed after a signal they dropped the decisive line that
shared no word with the planner's guess (amended 2026-11-14). With the kube-state-metrics and cAdvisor names fixed in the templates,
the Kubernetes naming is an assumption of v1, written here and in the adapter's doc comment.
`activity` is the exception: it returns the raw series of every metric whose name contains the
entity, so custom exporters are seen. In the reference run the decisive facts were
`kopia_backup_run_success` going from 1 to 0 and `kopia_backup_run_exit_code` from 0 to 143,
which no Kubernetes template matches. A name matching many series is cut by the 200,000
character raw cap of the gateway; the brief then says the result was truncated.

The baseline request of an intent is sent only when its window request returned data: a
baseline of nothing compares nothing and costs a request of the cap.

The entity's **proven selector `S`** is the map alias for that source when one is usable; for
metrics without an alias the template falls back to `N` matching as shown. For logs without an
alias the widening of the next paragraph finds one.

### Widening

For each (entity, source), in this order, each tried once, stopped at the first that returns data
(`memory::has_data`):

1. the exact selector of the map (alias of this entity on this source);
2. its aliases on the same source and the entities related to it (`entity_relation` usable rows);
3. logs only, nearby names: `stream_field_names`, then `stream_field_values` on the fields whose
   name contains `container`, `app`, `service`, `job` or `pod` (namespace fields excluded), at
   most 4 fields, scored locally with `forensics::similar`, values ≥ `SIMILAR_MIN` kept, best
   first, at most 3 tried. Metrics need no listing: the templates already match `N.*` and step 5
   matches the name anywhere;
4. the same entity on the other enabled sources of the same kind (the other cluster, the other
   index), steps 1 to 3 again there; this falls out of the round visiting every adapted source of
   the plan;
5. metrics only: the name pattern `{__name__=~".*N.*"}`.

What step 3 or 4 finds is stored at once as a learned alias through the existing `store_entry`
path: proven by the evidence of the request that returned data (`check_proof` holds: the
selector is in the arguments, the result has data, same source, same case), origin `learned`,
status `proposed`,
flagged unverified, dropped after 3 misses as every learned entry. The next run starts at step 1.
Nothing new to store; no new table.

### Bounds

- At most **20 source requests per round**, listing and baseline requests included. At the cap,
  Limier returns what it has and the brief lists under `Limits` the intents it did not run.
- The window comes from the plan and is never widened by code. Finding nothing is a fact for the
  brief; asking for a wider window is the model's decision in the follow-up round.
- Requests of one round run one after the other, with the existing per-call timeout. Parallel
  requests (at most 4 in flight per source) come when a round's wall time matters.
- Every request goes through the existing gateway path: toolset snapshot lookup, `refusal`,
  source cache (`cache::key`; a cache hit is not a request for the cap), evidence row with chain of
  custody (collector `agent`, as every run's evidence; the `fetch` steps record that Limier made
  the request), usage counters. A source that answers with an error is
  recorded as a `fetch` step with the message; Limier never retries the same request.

### Steps written

- `plan`: `{ "plan": <validated plan>, "refused": <message or null> }`.
- `fetch`: one per request: `{ "source", "tool", "arguments", "widening": 1..5, "evidence_id" | "error", "cached": bool }`.
- `brief`: `{ "text", "evidence_ids", "limits": [..] }`.

The UI timeline renders `plan` and `brief` as collapsible sections and the `fetch` steps as one
line, `12 requests, 2 cached, 1 error`, expanding to the list. No new endpoint.

## 6. Step 3: reduce (forensics)

Pure functions in `forensics::reduce`, fed the raw results and the baseline results, returning
counted facts. No verdicts: the model judges.

**Baseline.** For every logs intent that returned data and every metrics `query_range`, one more
request over `[start − (end − start), start)`, the same query. It counts toward the cap.

**Logs.** Lines are grouped into templates by the templating `digest` already uses, a
simplified Drain (He et al., ICWS 2017) without the prefix tree: tokens split on whitespace,
numbers, ISO dates, IPs and hex/UUID-like tokens replaced by `<*>`, then equal-length templates
that differ in at most 30% of their tokens merged. Baseline lines are counted on the first window
template they match; the rest are reported as one count. For each template: count in window, count in baseline, first and last seen, one example
line (redacted, ≤ 300 chars), whether it contains one of `digest::ERROR_WORDS`. Ordering:
`(count_w + 1) / (count_b + 1)` descending, then `count_w` descending. Output: at most 20
templates per source; the rest as one line, `47 other templates, unchanged against baseline`.
The `hits` series gives the per-bucket volume so the brief can say *volume rose from 3/min to
120/min at 02:14*.

**Metrics.** Per series: points, min, max, mean, last in the window and in the baseline; the
relative change of the mean; the timestamp of the largest step between two consecutive points.
Series ordered by relative change of the mean, at most 10 per source; the rest as one line. Under
30 points in either period the comparison is replaced by `too few points to compare` and the raw
summary is kept.

**Brief.** Rendered text, at most 12 000 characters, in this order: the plan in one sentence; per
source, per entity, the facts above with `[E-N]` (the conclusion's citation form) after each; `Limits`: `unknown` from the
plan, intents not run, sources that failed, selectors used that are unverified (`via_unverified`
propagates to the conclusion's confidence as today).

Later, only if the kopia run or a seeded scenario shows the ratio is not enough: change-point
detection and robust outliers from `augurs-changepoint` and `augurs-outlier` (Grafana Labs,
0.10.3 on crates.io as of 2026-11-13), seasonal decomposition from `augurs-mstl`. Not in v1.

**Dependency.** None. `drain3` 0.4.0 (crates.io, 2026-11-07) was read and is sound, but
`digest` already holds the templating, so a second implementation of the same job would be
duplication. Ratios need no statistics crate.

## 7. Step 4: synthesise and follow up

One model call with the Investigator system prompt plus the brief as the user turn. Tools
offered: the internal ones of the `Ask` kit (`memory_search`, `evidence_search`, lead tools,
`memory_remember`, `memory_relate`, `memory_forget`) and one new internal tool:

```
limier_fetch(entities, signals, window?, sources?, keywords?)
```

Same schema as the plan; `window` and `sources` default to the plan's. It runs §5 and §6 again
and returns the new brief as its result. It is the only way to reach a source in this mode:
`mcp_call` and `mcp_tools` are not offered, so no hand-written query reaches a source. At most
**2 `limier_fetch` per run**; a third is refused with a `rejected` step, `follow-up budget
reached`, and the budget notice asks for the answer.

Why no hand-written query at all in v1: the follow-up is where the model would write PromQL or
LogsQL for a case the templates do not cover, and that is exactly the error source measured in §1.
A template gap is a template to add, found by the `Limits` section of real runs. If a real case
shows a need the templates cannot meet, a `limier_query(source, query)` tool validated by a dry
run (`explain_query`, `prettify_query`) is the next step, specified then.

The budget of a pipeline run is counted in rounds: 1 plan call, 1 synthesis call, at most 2
follow-ups, each a Limier round of ≤ 20 requests and one model call; plus the existing token and
wall-time budgets unchanged. `Budget.max_tool_calls` stays for the fallback loop. `used` gains
`requests` and `rounds`; the UI's cost line shows requests instead of tool calls for pipeline runs.

## 8. Fallback

The old loop runs unchanged when:

- no enabled source has an adapter (v1: only VictoriaMetrics and VictoriaLogs; Grafana's
  `query_loki_logs` and Elasticsearch come next, each as one adapter file), or the component has
  no plan prompt, or no model is configured: the run uses the loop silently, no step;
- the plan is refused twice: a `fallback` step `{ "reason" }` is written, not rendered by the UI.
  A plan without an entity is refused, so a general question (*what alerts fired today?*) ends
  here.

On resume the mode is read from the log: a `fallback` step means the loop; a valid `plan` step
means the pipeline; an `assistant` step without a plan (a run started before this change) means
the loop.

Follow-up turns of a case opened before this change run the pipeline too; replay of their earlier
steps is unchanged.

## 9. Crate placement

| what | where | why |
|---|---|---|
| `Plan`, `Signal`, `check` | `domain::plan` | pure, hostile input, reused by the tool schema |
| templating, baseline ratios, series summary, brief rendering | `forensics::reduce` | pure lab, no IO |
| adapters: intent → tool arguments, result → lines/series | `precinct::limier::{victoriametrics, victorialogs}` | pure functions beside the gateway that runs them; tested with fixtures |
| widening, cap, parallel requests, learn | `precinct::limier` | needs the gateway, the map and the store |
| plan prompt, synthesis prompt, `limier_fetch` schema | `investigator` | component text and declaration |
| `plan`/`fetch`/`brief` rendering | `web/src/Conversation.tsx` | existing timeline |

No new crate: Limier has no dependency boundary of its own; a `limier` crate would be a module
with a `Cargo.toml`. The components design's `limier` row is withdrawn by this spec.

## 10. Measurement

Before any claim of improvement, the same question is run through the API on a restarted dev
server and the run rows compared. Reference: run `d9d8baf8` above.

| measure | reference | target |
|---|---|---|
| source requests | 40 | ≤ 12 (first run), fewer on the second run of the same question |
| tool errors | 15 | 0 from syntax or arguments |
| model calls | ~26 | ≤ 3 |
| tokens | 113 000 | ≤ 40 000 |
| status | `budget_exhausted` | `succeeded` |
| facts in the conclusion | the kopia job failures of the night, their times and error lines | the same, each cited |

Figures are reported from `run.used`, `run_step` counts and `usage_record`, before and after, in
the session and in the commit body. A seeded scenario with an answer key (the simulator) is not in
the repository yet; when it exists its score joins this table.

## 11. Testing

- `domain::plan`: hostile names and keywords refused, window bounded, sources outside the run
  refused, a valid plan round-trips.
- `forensics::reduce`: templating groups the same lines the same way twice; numbers and ids become
  `<*>`; ratio ordering; caps; `too few points`; brief under 12 000 chars with every fact cited.
- adapters: a plan gives exactly these tool arguments (snapshot tests on JSON); results of the real
  tool shapes (fixtures from `evidence.raw` of run `d9d8baf8`) parse into lines and series.
- server tests with the fake model and fake source, pattern of `tests/detective.rs`:
  - a scripted plan leads to the expected requests, a `brief` step, a conclusion, status
    `succeeded`, `used.requests` counted;
  - exact selector empty → listing → similar value → data → alias learned with the request's
    evidence as proof, and the next run of the same question skips the listing;
  - 20-request cap stops the round and the brief lists the intents not run;
  - a third `limier_fetch` is rejected;
  - `mcp_call` from the model is rejected in pipeline mode;
  - a plan refused twice falls back to the old loop with a `fallback` step;
  - a cached result is not counted as a request.
- the real-run comparison of §10.

## 12. Security claims

| claim | guard | test |
|---|---|---|
| model output cannot reach a source as a query | only templates build queries; names and keywords validated and regex-escaped; `mcp_call` not offered | `domain::plan::tests::hostile_names_are_refused`, `detective::pipeline_refuses_mcp_call` |
| a run cannot flood a source | 20 requests per round, 2 follow-ups, window ≤ 7 days, requests one at a time | `detective::request_cap_stops_the_round`, `domain::plan::tests::window_is_bounded` |
| widening cannot poison the map | learned aliases pass `check_proof` and `check_not_bare` like every learned entry | existing `domain::memory` tests, `detective::widening_learns_a_proven_alias` |
| nothing outside the turn's connectors | plan sources ⊆ run sources; requests go through the toolset snapshot lookup | `domain::plan::tests::sources_outside_the_run_are_refused` |

## 13. Out of scope

Grafana (Loki), Elasticsearch and Kubernetes adapters; `limier_query` with dry-run validation;
change-point and outlier detection; embeddings and similar-case retrieval (Archives, step 5);
Valkey or any cache outside Postgres; label and annotation suggestions (proposal queue).

## 14. Order of work

1. `domain::plan` with tests.
2. `forensics::reduce`: templating reused from digest, baseline ratios, series summary, brief; tests.
3. Adapters VictoriaMetrics and VictoriaLogs with fixture tests from run `d9d8baf8`.
4. `precinct::limier`: widening, cap, parallel requests, evidence, learning; `plan`/`fetch`/`brief`
   steps; `limier_fetch`; fallback; server tests.
5. Investigator prompts and declaration; web timeline rendering.
6. Real-run measurement of §10, figures in the commit body.
