# Generic path: explore, then query, then remember the selector

## 1. Why

A source without a recipe goes through the generic path: one plan call writes concrete tool
calls from the tool schemas alone. On the simulator with `--generic`, the generic path scores
2.5/10 (8 runs) against 7 to 9 with a recipe, for twice the tokens and time. Dirty and scaled
data with a recipe score 8 to 10, so the weak point is the generic path, which is the case of a
non-standard environment.

A failed run (immich, generic) shows why:

- The plan mixes listing calls (`streams`, `metrics`, `label_values`) with queries written
  before any listing was read: `status: 500`, `http_requests_total{status="500"}`. These
  names are guessed and select nothing.
- The follow-up `limier_fetch` is refused on its schema and the run ends without the
  decisive evidence.
- Nothing is learned: the next run guesses again.

Goal: on the generic path, write queries from names the source actually holds, and keep the
selector that worked so the next run skips the search.

## 2. Explore, then query

- `ToolCall` gains `explore: bool` (default `false`). The plan prompt says: for a source
  without an adapter where the environment map gives no selector for the entity, plan only
  listing calls (labels, label values, streams, field or metric names) and mark them
  `explore`; never write a query with a field, label or metric name that the map or a listing
  did not show.
- The round runs the `explore` calls first, without a baseline request (a listing has no
  "before").
- When at least one `explore` call ran, code makes one refine call to the plan model. Input:
  the question, the plan, and each explore result cut to a fixed budget per call. Output: a
  JSON object `{ "calls": [...] }` with the same call schema (no `explore` calls), checked by
  `plan::check` like the first plan. One refine call per round, never more; a refused or
  failed refine ends the round with the explore results only, noted under `Limits`.
- The refined calls then run as generic calls do today (with baseline), and the brief covers
  explore and query hits together.
- The refined plan is stored as a `plan` step with `"refined": true`, so a follow-up reuses
  the queries, not the listings.
- When the map already gives a selector, the plan marks nothing `explore`: no refine call, same
  cost as today.

## 3. Remember the selector

- A refined call may carry `selector`: the part of its arguments that designates the entity
  (for example `kubernetes.pod_name:immich*`).
- After the call returns, code stores the selector as a learned alias through the existing
  `learn()` only when all of these hold:
  - `check_entry` and `check_not_bare` accept it;
  - `check_proof` accepts it against the call's own evidence: same source, the selector is a
    token in the arguments, the result has data.
- From then on it behaves like every learned alias: unverified, tied to its evidence, shown on
  the map, forgettable in the UI, demoted after repeated misses.
- The next run's plan reads it on the map, so the entity is not explored again on that source.

Security: the selector is model output, so hostile. It is never executed by code; it is stored
as bounded map text and reaches a source only inside a later plan call that `plan::check`
validates. Vulnerability class: memory poisoning by model output. Test: a selector absent from
the arguments, or from a call without data, is not stored.

## 4. Verification

Unit and integration tests (`crates/server/tests/detective.rs`, fake LLM and MCP):

- A plan with `explore` calls runs them without baseline, makes one refine call, then runs the
  refined calls.
- A plan without `explore` calls makes no refine call.
- A refused refine ends the round with the explore results and a `Limits` line.
- A refined call that returned data stores its selector; one without data, or whose selector
  is not in its arguments, stores nothing.
- A follow-up reuses the refined plan.

Real runs (before/after, the cases that show the bug only): `--generic` on
`immich-disk-full` and `kopia-timeout`, two runs each, the first on empty memory, the second
with what the first learned. Recorded: score, requests, tokens, seconds. Expected: run 1 well
above 2.5; run 2 cheaper than run 1 (no explore, no refine).

## 5. Out of scope

- Learning the whole call (tool and argument shape): the model writes a valid call once it has
  the schema and the real names; the selector is the costly part.
- Recipe paths: they already widen and learn.
- Asking the operator, and deeper analysis: separate sub-projects.
