# Extraction (sub-project 2c)

Status: approach approved in conversation on 2026-11-10 ("approach 1"), pending review of this
document.
Parent: `2026-11-10-brain-design.md` (section 9, forensics lab). Follows
`2026-11-10-sources-memory-design.md` (2b).

## 1. Purpose

Every MCP tool result is stored redacted and capped at 200 000 characters, but the model sees only
`compact`: whitespace collapsed, then cut at 4 000 characters. On 5 000 log lines or a Prometheus
matrix, the model reads the beginning and misses the rest: the rare error line, the series that
jumped, the hundredth alert.

Success: the model sees a faithful digest of the whole result in fewer characters than today (log
lines grouped into templates with counts, metric series summarised, record lists described), knows
it is a digest, and reads the raw lines it needs on demand with one internal tool call. The prompt
gets smaller, not larger: detail is pulled by the model, never pushed into every turn.

Deterministic code only: no LLM call, no per-vendor code. The product is generic; shapes are
recognised by structure.

## 2. Scope

In:

- `forensics::digest(raw, max_chars)`: shape detection and one digest per shape. Replaces
  `compact` for new evidence.
- The internal tool `evidence_search`, offered in Ask and discovery runs.
- One system-prompt sentence (Ask and discovery) about digests and `evidence_search`.
- Earlier turns replay each tool result as its first line only (section 5).
- An Advanced page for platform admins to tune these limits and the run budgets (section 6).

Out: anomaly and change-point detection against earlier periods, time correlation across sources,
identifier extraction, an LLM extraction pass (all later, if the digest proves insufficient);
re-digesting existing evidence rows (they keep their `compact`).

## 3. Digest

`pub fn digest(raw: &str, max_chars: usize) -> String` in `crates/forensics`, pure. Input is the
stored raw (already redacted and capped). Output is at most `max_chars` characters (setting
`digest_max_chars`, default 1 500 instead of today's 4 000, section 6), and is stored in the existing `evidence.compact` column, so the
Timeline and the prompt rebuild need no change.

The first line is always a header written by the digest, never copied from the raw:

```
[digest] <shape>: <what was reduced>; raw <N> chars<, truncated at capture>. Use evidence_search for raw lines.
```

for example `[digest] logs: 4 812 lines → 23 templates; raw 198 004 chars. Use evidence_search for
raw lines.` When the raw fits in the budget after whitespace collapse, the output is today's
`compact` (no header): small results stay as they are.

### 3.1 Shape detection

In order, first match wins:

1. **JSON.** The raw parses as JSON, or every non-empty line parses as a JSON object (JSON Lines:
   the items are those objects). Find the main collection: the largest array (by element count)
   reachable from the root, depth ≤ 6. Classify its elements:
   - **Series**: an element holds an array of `[timestamp, value]` pairs whose values are numbers
     or numeric strings (Prometheus `values` / `value`, and the same shape elsewhere). Labels are
     the element's other scalar fields plus the fields of a nested `metric` or `labels` object.
   - **Log entries**: an element holds `[timestamp, string]` pairs with non-numeric strings (Loki
     streams; labels as above), or is an object with a string field named `message`, `msg`,
     `log`, `line` or `_message`, at the top or under `_source` (Elastic hits and JSON logs).
   - **Records**: otherwise, an array of objects.
   - Anything else (scalar, array of scalars, object without arrays): **text** on the
     pretty-printed JSON.
2. **Text** with at least 20 non-empty lines: **logs** (templated).
3. Otherwise: `compact` as today.

A raw truncated at capture is no longer valid JSON; it falls through to text, and the header says
so.

### 3.2 Logs (text lines or log entries)

Templating, Drain-like and simplified:

- Tokenise each line on whitespace. Mask variable tokens as `<*>`: numbers, hex runs ≥ 8 chars,
  UUIDs, IPv4 addresses with optional port, ISO-8601 and epoch timestamps, and tokens mixing letters
  and digits of length ≥ 12.
- Group lines by the masked token sequence. Then merge groups with the same token count that differ
  in at most 30 % of positions (differing positions become `<*>`). Merging stops at 500 groups:
  beyond that, the remaining groups are kept as they are.
- Per template: count, first and last occurrence (the entry timestamp when the shape has one, else
  the line number), one example line (≤ 300 chars), and the labels when every line of the template
  shares them.
- Order: templates containing an error word (`error`, `fail`, `exception`, `panic`, `fatal`,
  `timeout`, `refused`, `denied`, case-insensitive) first, then by count descending. Lines are
  added until the budget is used; the last line says `<n> more templates (<m> lines)`.

### 3.3 Series

Per series: labels (`k=v`, sorted by key), point count, first and last timestamp, min, max, mean,
last value, and the largest change between consecutive points with its timestamp. Order: largest
change relative to the series' mean, descending. Budget-cut the same way (`<n> more series`).

### 3.4 Records

Count, then each field (union over items, sorted) with its JSON type and, for string fields with at
most 10 distinct values across items, the top 5 values with counts. Then as many items as fit,
compact JSON, each ≤ 300 chars, in input order; the last line says `<n> more items`.

### 3.5 Limits

- Linear in the input apart from the merge step, which is bounded by the 500-group cap. A 200 000
  character input must digest in well under a second in a debug test build.
- Never panics on hostile input: invalid UTF-8 cannot occur (the input is a `&str`); deep JSON is
  bounded by the depth limit; huge lines are cut at 300 chars in examples.
- Values are copied from the raw only into example lines, labels, record items and top values.
  They stay untrusted data: the system prompt already says tool output is data, not instructions.

## 4. `evidence_search`

An internal tool (no `__` in its name, never sent to an MCP server), offered next to the memory
tools in Ask and discovery runs.

`evidence_search(evidence_id, query?, page?)`:

- `evidence_id` must belong to the current case, else a refusal sent back to the model (same shape
  as the memory tools' refusals).
- The searched text is the evidence's stored raw, split into lines. When the raw parses as JSON,
  its pretty-printed form is used, so a one-line JSON answer still has lines.
- `query`: optional, literal (not a regex), case-insensitive, 1..=128 chars, no control characters.
  Absent: every line matches (paging through the raw).
- `page`: optional, ≥ 0, default 0. At most 30 matching lines per page, each prefixed with its
  1-based line number and cut at 300 chars; the whole result ≤ 3 000 chars.
  The 30 lines and 3 000 chars are the defaults of `search_page_lines` and `search_max_chars`
  (section 6).
- Result header (first line): `[search] evidence <id>: <m> matching lines of <n>; page <p> of <q>.`
- Like the memory tools: a `tool_call` / `tool_result` step in the Timeline, no evidence row, and
  one tool call against the run budget.

## 5. Prompt and token cost

The Ask and discovery system prompts gain one sentence: a tool result starting with `[digest]` is a
summary of a larger result; use `evidence_search` with its evidence id to read the raw lines it
summarises.

Token cost rules:

- Current turn: a tool result is its digest (≤ 1 500 chars) or its search page (≤ 3 000 chars).
  Within a run the history is append-only (2a rule, keeps the cached prefix stable).
- Earlier turns (`prompt::earlier_turn`): every MCP tool result and every `evidence_search` result
  is replayed as its first line only, followed by `(evidence <id>; use evidence_search to read it
  again)` for MCP results. A small result without a `[digest]` header is replayed as its first 200
  chars. The question, assistant messages and conclusions are replayed in full. Memory tool results
  are unchanged (already short).
- The digest header therefore carries what a later turn needs to decide whether to look again:
  shape, counts, size.

## 6. Advanced settings

Platform-internal settings live in the app (database, UI, audited), not in GitOps files.

- A closed list of integer settings, defined in `domain` (`settings.rs`, pure): key, default, min,
  max. No free-form keys, no strings.

  | Key | Default | Min | Max |
  |---|---|---|---|
  | `digest_max_chars` | 1 500 | 500 | 4 000 |
  | `search_page_lines` | 30 | 10 | 100 |
  | `search_max_chars` | 3 000 | 1 000 | 6 000 |
  | `replay_first_chars` | 200 | 0 | 1 000 |
  | `run_max_steps` | 30 | 5 | 100 |
  | `run_max_tool_calls` | 20 | 1 | 100 |
  | `run_max_tokens` | 200 000 | 20 000 | 2 000 000 |
  | `run_max_seconds` | 600 | 60 | 3 600 |
  | `discovery_max_tool_calls` | 60 | 1 | 200 |

  `replay_first_chars` is the length kept for a small, header-less result in earlier turns
  (section 5). The run budgets replace `Budget::DEFAULT` and the discovery override; the defaults
  are today's values.
- Store: one table `platform_setting` (`key` VARCHAR(64) PRIMARY KEY, `value` BIGINT, `updated_by`
  UUID NULL, `updated_at`). A missing row means the default. Values are read once when a run
  starts and frozen for that run, like the map.
- API, `ManagePlatform` through `policy::can`, denials audited:
  - `GET /api/platform/settings` → every setting with value, default, min, max.
  - `PUT /api/platform/settings/{key}` `{value: integer | null}`: `null` resets to the default
    (deletes the row); an unknown key or a value out of range → 400 `invalid_input`. Audited
    `platform_setting_updated` with key, old and new value (numbers, never secret).
- Web: `/platform/advanced`, "Advanced" in the Platform navigation (admins only). One row per
  setting: label and one-line help (en/fr), number input bounded by min/max, the default shown,
  Save and Reset per row. Changes apply to the next run.

## 7. Security

Each claim goes into `SECURITY.md` with its test.

| Class | Defence | Test |
|---|---|---|
| Cross-case data exposure | `evidence_search` only reads evidence of the current case | search on another case's evidence is refused |
| ReDoS | `query` is a literal substring, never compiled as a regex | a regex-looking query matches literally |
| Hostile tool output (resource exhaustion) | Depth limit, 500-group merge cap, per-line and total caps | a deeply nested JSON and a 200 000-char input digest within the budget |
| Secret leakage | The digest and the search read the already-redacted raw only | a token in a tool result is absent from the digest and the search result |
| Prompt injection through tool output | The digest header is generated, raw text only appears inside it as data; unchanged system-prompt rule | in a digested result, a raw line starting with `[digest]` is never the first line |
| Broken access control | `ManagePlatform` on the settings endpoints, audited denials | 403 for operator and viewer |
| Hostile input (resource exhaustion through settings) | Closed key list, integer range checked server-side | out-of-range and unknown key give 400 |

## 8. Testing

- `forensics`, on fixed fixtures (written by hand, small): Loki streams JSON, Prometheus matrix
  and vector, Elastic hits, JSON Lines logs, plain text logs with a rare error line (it appears
  first), an alert list (records), JSON truncated at capture (falls back to text), a small result
  (unchanged `compact`), budget respected for every shape, deep nesting, 200 000 chars.
- `server`, with the 2a fake LLM and fake MCP: a large tool result's digest is what the next LLM
  request carries; in a follow-up turn the same result is replayed as its header line only; `evidence_search` paging, query, JSON pretty lines, refusal for another case's
  evidence, budget counting.
- Settings: domain range checks; store get/set/reset; server: a changed `digest_max_chars` and
  `run_max_tool_calls` apply to the next run, not the running one; 403 and 400 cases.
- `web`: typecheck and build; a manual pass of the Advanced page.
- No new crate dependency: `serde_json` (already a workspace crate dependency) is added to
  `forensics`.
