# Tooled discovery (sub-project 2e)

Status: draft, pending review.
Follows `2026-11-10-extraction-design.md` (2c) and `2026-11-10-investigation-design.md` (2d).

## 1. Purpose

On a large estate (Elasticsearch with about 400 indices, hundreds of GB), discovery does not know
how to search. Nothing asks it to reason per index pattern or to sample document formats; the
records digest shows about 10 names out of 400; one model decision buys one MCP call, so 60 calls
cannot cover the estate. In Ask, nothing stops `index: *` without a time range, which costs the
cluster and returns nothing useful.

Success, measured on the Elasticsearch sim (`just sim-up`, `just sim-seed`): one discovery run
records the 5 index families and the 3 legacy indices, and for each family its time field,
message field, service field and level field, within the discovery budget. A follow-up Ask on
"why did checkout fail in the last hour?" queries a specific pattern with a time range and finds
the planted incident. The same two runs before the change are the baseline.

Baseline discovery (2026-11-10, before the change): budget exhausted at 60 tool calls, 18 model
turns, 55.6 k tokens, 114 s. About 47 `list_indices` with guessed prefixes (`metric-*`, `a-*`,
`b-*`), 11 `evidence_search` that all returned the same truncated line, 0 `get_mappings`, 0
`search`, 0 `memory_propose`. Families seen: app, k8s, logs, access; java missed; no field
recorded.

## 2. Scope

In:

- Method rules in the discovery prompt and query rules in the Ask prompt (section 3).
- Name patterns in the records digest (section 4).
- The internal tool `fan_out`: one model decision, several bounded MCP calls (section 5).
- A deploy note on read-only accounts and cluster-side limits for Elasticsearch (section 6).

Out, with the reason:

- Declarative discovery recipes in YAML (per source type, run without the model). `fan_out`
  gives the same reach for one model turn per step, without a templating mini-language to build
  and secure. Revisit if the measured run still spends most of its turns on fixed sequences.
- Free shell or script execution by the agent: tool output is hostile, a prompt injection in a
  log line must never reach a shell holding infrastructure credentials.
- Per-vendor code: everything stays generic; vendor knowledge lives in the prompt rules as
  examples and in the memory the run writes.

## 3. Prompt rules

`DISCOVERY_SYSTEM` gains (one constant, still byte-stable):

- Group names before inspecting them: index or stream names that differ only by a date or a
  number are one pattern. Reason per pattern, never per item.
- Per pattern: read the mapping or schema of the most recent item only, then 2 or 3 recent
  records in a short time window. Use `fan_out` when the same tool applies to several patterns.
- Record per pattern, with `memory_propose`: the pattern, its time field, its message field,
  the fields that name the service and the level, and an example query.
- Never query everything: always a specific pattern, a time range and a small size.

The Ask system prompt (`prompt::SYSTEM`) gains:

- Query a specific pattern taken from the environment map or memory, never `*`; always a time
  range around the question's window; a small size; prefer counts and aggregations to raw hits
  when the question is about volume.

## 4. Name patterns in the records digest

In the records shape of `forensics::digest`, a string field with more than 10 distinct values
today shows nothing. It gains name patterns:

- Pattern of a value: every run of ASCII digits replaced by `<n>`
  (`logs-checkout-2026.11.10` → `logs-checkout-<n>.<n>.<n>`).
- Shown only when the patterns are at most half the distinct values (the field really is a
  family of names, not identifiers): `index: 395 values, 31 patterns: logs-checkout-<n>.<n>.<n>
  ×14, …`, ordered by count descending then pattern, cut to half the digest budget, ending with
  `<k> more patterns`.
- Pure, linear, no new dependency. The log templater is unchanged.

Measured on the sim: the Elasticsearch MCP server answers `list_indices` with two text blocks, a
prose line (`Found 395 indices:`) and one JSON array of 27 000 chars. `extract_text` joins them,
the join is not JSON, and the digest falls back to a 2-line text shape: the model sees about 17 of
395 names, in no order. So `json_shape` gains one fallback: when `raw` does not parse, the first
line that starts with `[` or `{` and parses to the end of `raw` is shaped instead, provided the
lines before it total at most 200 chars. The header says `after a <k>-char preamble`; the
preamble itself is never copied (the header stays generated). The array then reaches the records
shape and its `index` field gets the name patterns above.
`evidence_search` uses the same fallback before pretty-printing, so a search over that result
returns one line per index instead of the same 27 000-char line cut at the page size.

## 5. `fan_out`

An internal tool, offered in Ask and discovery runs, next to `evidence_search`.

`fan_out(tool, calls)`:

- `tool`: the name of one MCP tool offered in this run (with its `__` prefix). Internal tools
  are refused, `fan_out` included (no nesting).
- `calls`: an array of 1..=`fan_out_max_calls` argument objects (setting, default 10, range
  2..=25).
- Each call goes through exactly the path of a direct call: allowlist, policy check, timeout,
  redaction, raw cap, one evidence row with its digest. A failed call is reported in the result,
  it does not fail the others.
- At most 4 calls run at once per run (constant; protects the source, not the platform).
- Result: a header `[fan_out] <tool>: <n> calls, <ok> ok, <failed> failed.`, then one block per
  call, in input order: `E-<id>` and the arguments (compact, cut at 120 chars), then its digest
  cut to an equal share of `search_max_chars`. The full digest and raw stay readable with
  `evidence_search`.
- Budget: one tool call against `run_max_tool_calls` (it is one model decision), and each
  sub-call against a new cap `run_max_mcp_calls` (setting, default 60, range 1..=500;
  `discovery_max_mcp_calls` default 300, range 1..=1 000) that also counts direct MCP calls.
  A `fan_out` that would exceed the cap is refused before any call, with the remaining count.
- Timeline: one `tool_call` / `tool_result` step for the `fan_out`, plus the evidence rows.

## 6. Deploy note

The deployment documentation (the README deploy section, or `docs/deploy.md` if it outgrows it) gains a section on read-only sources for Elasticsearch: a role with `read` and
`view_index_metadata` on the index patterns the platform may see, `allowed_tools` in the MCP file,
and the cluster-side limits that bound a bad query whatever the agent does
(`search.default_search_timeout`, `search.max_buckets`, `search.allow_expensive_queries: false`).

## 7. Security

Each claim goes into `SECURITY.md` with its test.

| Class | Defence | Test |
|---|---|---|
| Resource exhaustion of a source | 4 concurrent calls per run, `run_max_mcp_calls` checked before a `fan_out` starts | a `fan_out` over the remaining cap is refused and makes no call |
| Broken access control | each sub-call takes the direct-call path (allowlist, `policy::can`) | a `fan_out` naming a tool outside `allowed_tools` is refused |
| Hostile model output | closed argument shape, call count bounded, internal tools and nesting refused | `fan_out` of `fan_out` and of `memory_propose` refused |
| Hostile tool output | sub-results are digests labelled as data; arguments echoed cut at 120 chars | unchanged digest tests; a sub-result starting with `[fan_out]` is never the first line |

## 8. Testing

- `forensics`: name patterns shown for a family of dated names, not shown for identifiers,
  budget respected, ordering,
  the preamble fallback (shaped after a short preamble, not after a 201-char one, preamble never
  echoed, one parse attempt only).
- `server`, with the fake LLM and fake MCP: a `fan_out` of 3 calls makes 3 MCP calls, 3 evidence
  rows and counts 1 tool call and 3 MCP calls; a failed sub-call is reported and the others
  succeed; the refusals of section 7; concurrency never exceeds 4.
- Prompt tests: the new rules are present in both constants.
- Measured: baseline and after on the Elasticsearch sim, the numbers (tool calls, MCP calls,
  tokens, seconds, families and fields recorded) written in the plan's ledger and summarised in
  the commit that closes the sub-project.

No new dependency.
