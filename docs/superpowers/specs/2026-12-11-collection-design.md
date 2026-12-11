# Collection: guard rails, counts first, bounded parallelism

Status: draft, pending review.

Relates to: `2026-11-13-limier-pipeline-design.md` (this spec changes its "Bounds" section: requests
of a round no longer run one after the other, and it delivers the "at most 4 in flight per source"
that section announced).

## 1. Purpose

Operators report that an investigation queries everything on every source and is slow. On enterprise
sources the requests are slow, some time out, and some return huge results.

What the code does today (`crates/precinct/src/run/pipeline.rs`):

- `round` walks entities x sources x fan-out values x signals and awaits each request in turn.
- Each source call may take 120 s (`crates/connectors/src/mcp.rs`, `call_tool`); a run has 600 s. A
  source that just timed out is queried again for the next signal.
- A logs signal is read as up to 1000 raw lines over the whole window, then the same over the
  baseline.

Measured on the dev database (30 days, requests not served from the cache):

| source / tool | requests | median s | p95 s | mean result chars | cut at 200 000 |
|---|---|---|---|---|---|
| victorialogs `query` (raw lines) | 127 | 2.0 | 3.7 | 83 573 | 4 |
| victorialogs `hits` (counts) | 106 | 0.3 | 3.9 | 571 | 0 |
| victoriametrics `query_range` | 733 | 0.0 | 0.5 | 72 655 | 21 |

Dev sources are small and local: these figures show the shape, not the enterprise durations. §7 gives
the read-only export that produces the same table on an enterprise instance.

Goal: no run lost to one slow source, lighter log requests, and a round whose wall time is close to its
slowest source instead of the sum of all requests. The conclusion must stay as correct as today.

## 2. Decisions

- Three steps, delivered and measured one at a time, in this order: guard rails, counts first,
  bounded parallelism. Parallelism comes last because it adds load to a source that may already be
  slow; the first two steps remove load.
- No change to prompts, plan format, UI, alert path or statistics. Those are later specs.
- No new dependency: `tokio::task::JoinSet` and `tokio::sync::Semaphore` cover step 3.
- No new setting. The numbers below are constants next to `MAX_REQUESTS`.

## 3. Step 1: guard rails

**Timeout bounded by the run.** `McpServer::call_tool` takes the timeout as an argument. The gateway
(`precinct/src/run.rs`, `gateway`) passes `min(120 s, seconds left in the run)`, at least 1 s. The error
text keeps the form `timed out after N s`, which the gateway already maps to `timed out`.

**A source that times out is left alone.** `Round` counts consecutive `timed out` outcomes per source.
At `MAX_SOURCE_TIMEOUTS = 2`, every later request to that source in the round is not sent: it goes to
`round.not_run` as `<signal> on <source> (<tool>): source timed out`, which the brief already prints
under `Limits`. A stored answer from that source resets its count. The count lives in the round: a
follow-up round tries the source again.

**Duration recorded.** A `fetch` step that reached the source carries `ms`, the wall time of the call.
Step timestamps stop measuring it once requests overlap (step 3), and the later statistics spec reads
it.

## 4. Step 2: counts first for logs

Applies to a named entity on a logs source, signals `errors`, `restarts` and `jobs` (`round`, `Kind::Logs`
branch). `activity` already reads patterns, the sweep already counts, metrics are unchanged.

For each signal, once the selector is found:

1. **Count.** One request built from the recipe's `activity` template (`hits`, 48 buckets) with the
   selector and the signal's filter, over the window, with its baseline when the window has data
   (`window_request`, as today). The result is a fact of the brief: how many, and when.
2. **Nothing counted: stop.** No line request for that signal.
3. **Lines where the count stands out.** The line request of today, over a narrowed period: from the
   first to the last bucket whose count is above the mean bucket count of the baseline, one bucket
   added on each side. Its baseline is the period of the same length just before it
   (`Window::baseline`). When no bucket stands out, or the baseline is empty, the period is the whole
   window: exactly today's request.

The narrowing is a pure function in `forensics` (buckets of the window, buckets of the baseline, the
window; returns a window), next to the series reader it reuses. A recipe without an `activity`
template keeps today's behaviour.

What this changes for a source: a signal with no match costs one count instead of one line scan; a
signal with a burst reads lines around the burst instead of 1000 arbitrary lines of a two-day window.
What it costs: one more request for a signal with matches (count, count baseline, lines, lines baseline
instead of lines, lines baseline), against the 20-request cap.

Assumption to check before building this step: on the enterprise sources a `hits` request is clearly
faster than a `query` request. The export of §7 answers it. If it is not, this step is dropped and the
spec says so.

## 5. Step 3: bounded parallelism

**Unit: a wave.** A wave is a list of requests that do not depend on each other's results. `request`
is split in three:

- `admit`, in order, on the context: toolset lookup, fan-out scope, request cap, `refusal`, source
  cache lookup. A cached request is settled at once; a request past the cap goes to `not_run`. The
  cap therefore cuts at the same request on every run.
- `call`, concurrent, without the context: the source call only, on the `McpServer` handle.
- `settle`, in admitted order, on the context: usage counters, redaction, evidence row, cache write,
  `fetch` step. Steps and evidence ids follow the admitted order, never the arrival order.

**Bounds.** At most `MAX_IN_FLIGHT_PER_SOURCE = 4` calls per source, by a semaphore per source; sources
run side by side. The per-source timeout count of step 1 is shared by the calls of a wave: a call that
has not started when the count reaches 2 is not sent.

**Waves of a round.**

1. Selector search for each (entity, logs source), one request after the other as today: each probe
   decides the next. The learned alias makes it one request in the usual case.
2. One wave: every window request of the round, metrics and log counts, every entity, source and
   fan-out value; metric baselines join this wave, since they are fetched whatever the window holds.
3. One wave: the baselines that depend on data in the window, and the line requests of step 2.
4. One wave: the baselines of those line requests.

`sweep` and `generic_requests` use the same two-wave shape (requests, then baselines). `round.fetched`
is filled in today's order, so the brief does not change.

Tool calls of one model message (`run.rs`, `drive`) stay sequential: after this spec they are internal
writes and one `limier_fetch`, with nothing to gain.

## 6. Errors and limits

| case | behaviour |
|---|---|
| a call fails or times out inside a wave | the other calls of the wave finish; the failure is a `fetch` step with `error` and a line under `Limits`, as today |
| run cancelled during a wave | the wave is dropped; calls in flight are aborted with the `JoinSet` |
| run out of seconds | `refusal` answers `budget reached` at `admit`, as today |
| source at its timeout count | remaining requests listed under `Limits`, the brief is built with what was fetched |

## 7. Measurement

Read-only export, aggregates only (no query text, no log line, no system name), to run on an enterprise
instance before step 1 and after each step:

```sql
select s.payload->>'source' as source,
       s.payload->>'tool' as tool,
       count(*) as requests,
       count(*) filter (where s.payload->>'error' = 'timed out') as timeouts,
       count(*) filter (where s.payload ? 'error') as errors,
       round((percentile_cont(0.5) within group (order by extract(epoch from s.created_at - p.created_at)))::numeric, 1) as p50_s,
       round((percentile_cont(0.95) within group (order by extract(epoch from s.created_at - p.created_at)))::numeric, 1) as p95_s,
       round(max(extract(epoch from s.created_at - p.created_at))::numeric, 1) as max_s,
       round(avg(e.raw_chars)) as avg_chars,
       count(*) filter (where e.truncated) as truncated
from run_step s
join run_step p on p.run_id = s.run_id and p.seq = s.seq - 1
left join evidence e on e.id = (s.payload->>'evidence_id')::bigint
where s.kind = 'fetch'
  and not coalesce((s.payload->>'cached')::boolean, false)
  and s.created_at > now() - interval '30 days'
group by 1, 2
order by 1, 2;
```

After step 1 the durations come from `ms` instead of step timestamps.

Before/after of each step, on the simulator scenarios that have an answer key
(`just sim-scenario seed|run|score`, with `--scale` for volume), only those that exercise the step:

1. score against the answer key: must not drop;
2. source requests, timeouts, result characters;
3. seconds from the plan to the brief, and to the conclusion.

The simulator's sources are fast. Wall-time gain of step 3 is proven by a server test with a fake
source that sleeps (§8) and confirmed by the export on the enterprise instance.

## 8. Tests

Server tests with the fake model and the fake source, pattern of `crates/server/tests/detective.rs`:

- step 1: a source that times out twice gets no third request and the brief lists the rest under
  `Limits`; a source that answers between two timeouts is not stopped; a `fetch` step carries `ms`;
- step 2: a signal counted at zero sends no line request; a burst narrows the line request to its
  buckets; a flat count sends today's request; a recipe without `activity` sends today's request;
- step 3: with a fake source sleeping 200 ms, a round of 8 requests on 2 sources ends in under 1 s;
  no more than 4 calls of one source overlap; step order and evidence order are identical on two runs;
  the 20-request cap cuts at the same request as before; a cached result is still not counted.

Unit tests in `forensics` for the narrowing function: burst, flat, empty baseline, burst at the edge
of the window.

## 9. Security claims

| claim | guard | test |
|---|---|---|
| a run cannot flood a source | 20 requests per round, at most 4 in flight per source, a source left alone after 2 timeouts | `detective::request_cap_stops_the_round`, `detective::calls_per_source_are_bounded`, `detective::timed_out_source_is_left_alone` |
| concurrency does not change what is stored | `settle` runs in admitted order on the context; redaction and scrub stay in `settle` | `detective::step_order_is_stable` |
| a narrowed period never leaves the plan's window | the narrowing function clamps to the window | `forensics` unit test on a burst at the edge |

Vulnerability class guarded: resource exhaustion of a third-party source through request building.
`request_cap_stops_the_round` exists; the other tests named here are added by this spec. The earlier
spec's row for this claim ("requests one at a time") is updated with step 3.

## 10. Out of scope

Choosing fewer sources or signals (yield statistics spec); the `limier_fetch` contract and lead writes
(model turns spec); operator stop, redirect and deepen, queue priority (operator control spec); alert
routing; parallel selector search; a setting for the timeout or the in-flight bound.

## 11. Order of work

1. Step 1 with its tests; export on the enterprise instance.
2. Decision on step 2 from the export; step 2 with its tests and its before/after.
3. Step 3 with its tests and its before/after.

## 12. Review notes (2026-12-11)

A review of this draft challenged its assumptions against the dev databases and the code. Nothing
below is decided; the notes are the input of the next revision.

**How to read the numbers.** The dev sources are small, local and clean. Enterprise sources are
dirty, hard to link and very large, at least when an operator starts using basile, and that is the
case basile is built for. A dev figure shows a mechanism, never a magnitude: no step is kept, frozen
or dropped on a dev duration, volume, timeout count or empty-result rate. Magnitudes come from the
simulator at scale with dirty data and from the export of §7.

**Mechanisms seen, independent of volume or worse with it.**

- A large log result is cut at 200 000 characters: on one measured signal 847 lines were 2.14 M
  characters, so about 9 % reached the model. The more lines a source holds, the smaller and the
  more arbitrary the part the conclusion rests on.
- 45 % of the rounds reach the 20-request cap (38 of 84 on `basile`, 72 of 154 on the simulator),
  and the cap cuts in loop order, so the same signals and sources lose coverage. Step 2 as written
  adds requests against that cap (estimated 91 to 145 on the logs signals of the dev mix).
- A local timeout does not stop the query at the source. The `query` and `query_range` tools take a
  `timeout` argument that no recipe passes; `hits` has none. Whether the source really cancels was
  not tested.
- `round` never checks for cancellation between two requests, although §6 assumes a cancelled run
  drops its wave.
- The export of §7 groups by source and tool, so `query` mixes raw lines with the `patterns`
  request.

**Assumptions still open, to settle at scale and not on dev.**

- The share of wall time spent in source calls. On dev it is about 6 %, the model takes the rest;
  this says nothing about slow sources and does not argue against step 3.
- Whether a count is clearly cheaper than a line request (§4). On dev both took the same time for
  the same filter; the 0.3 s against 2.0 s of §1 compares different requests.
- How often a source times out. Dev shows none.

**Options to weigh in the next revision.**

1. Step 1, plus the run deadline passed as the source's `timeout` argument where the tool has one,
   a cancellation check between the requests of a round, and the export extended with the share of
   source time per run, the rounds at the cap and a flag for pattern requests, with the thresholds
   that decide steps 2 and 3 written before either is built.
2. Signal-filtered pattern statistics as an alternative to step 2: the recipe's `patterns` template
   with the signal's filter, one request that counts every matching line (29 shapes covered 846
   lines in 139 000 characters on the measured signal) instead of a truncated sample. It loses the
   raw fields and the shape of the burst. To compare with counts first on the large-log scenarios,
   answer-key score first.
3. Fewer requests for the same facts, to free the cap: window and baseline as one contiguous
   request (271 of 1092 dev requests are such a pair), templates of one signal joined with `or`
   (checked on VictoriaMetrics). Results already truncated would double, and the source cache is
   invalidated once.
4. Round-robin over entities and sources before the cap, if option 3 does not bring the rounds
   back under it.

**Not retained: skipping a template that came back empty on earlier runs.** On dirty data an empty
result often means a wrong selector or label rather than an absent signal, and an empty result is
sometimes the negative evidence a conclusion cites. Skipping would lock the mistake in.

**Gap in this spec.** Selector search is treated as one request in the usual case and stays
sequential and out of scope (§5, §10). On dirty sources the unusual case is the norm: finding the
right selector and linking one entity across sources is where relevance is won or lost. It was not
studied in this review and should be before the order of the steps is fixed.

**Before the next revision.** Check that the simulator can run dirty scenarios at scale with a slow
source; if it cannot inject latency, that comes first. Then decide steps 2 and 3 and options 2 and 3
there and on the enterprise export.
