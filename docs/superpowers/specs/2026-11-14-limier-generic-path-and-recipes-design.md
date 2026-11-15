# Limier: generic path for any MCP, recipes for known ones

Status: agreed with the maintainer on 2026-11-14. Replaces the earlier "adapter plugins" draft.

## 1. Why

A source in Basile is whatever MCP server a team enables. Basile does not need a connector per
product: the MCP server already is the connector.

Today `crates/precinct/src/limier.rs` hardcodes request templates for two MCP servers,
VictoriaMetrics (PromQL over `query_range`) and VictoriaLogs (LogsQL over `query`, `hits` and
`stream_field_*`). A source that neither matches falls back to the free tool loop, which costs
about 4x the tokens (pipeline spec, section 10).

The templates are only an optimization. So:
- the **generic path** gives every MCP the cheap pipeline (plan, fetch, reduce, synthesis);
- **recipes** keep hand-written queries for MCP servers we know, because they are cheaper to plan
  and more reliable than queries the model writes.

## 2. Generic path

1. **Plan (one LLM call).** The planner receives, per enabled source, the tool names, their
   descriptions and their input schemas (already cached by the MCP client). It answers with
   concrete calls: `{source, tool, arguments, signal, subject, time: {start, end}}`. `time` holds
   JSON pointers (RFC 6901) to the arguments that carry the window; code writes the window there,
   keeping the value's type (RFC 3339 string, epoch seconds or epoch milliseconds), and builds the
   baseline the same way. `time` is optional: a tool without a time range (a pod list, active
   alerts) is called once, with no baseline.
2. **Fetch (code).** Each call is checked before it runs:
   - the tool exists on that source and is not a write tool (read-only mode already filters them);
   - arguments validate against the tool's input schema (types, required, no unknown keys);
   - the `time` pointers are distinct and point at arguments that exist; code overwrites them, so
     the model cannot move the window;
   - caps: calls per source, total calls, result size (the existing limits).
   The baseline is the same call with the `time` arguments moved back, as today.
3. **Reduce (code).** The result shape (series, log lines, records) is detected from the result
   itself, not declared: Prometheus-style matrix, JSON lines with a message field, or a JSON array
   of objects. Anything else is kept as raw records with the existing digest.
4. **Synthesis (one LLM call)**, unchanged.

Model output is hostile (`SECURITY.md`): the guard is the schema check plus read-only sources. The
vulnerability class is injection through tool arguments into the source's query language; the
source is read-only, so the worst case is an expensive or wrong query, bounded by the caps. Tests:
unknown tool, unknown argument, wrong type, moved window, write tool, cap reached.

## 3. Recipes

A recipe is a YAML file for one known MCP server. When a source matches a recipe, the planner
gets only the recipe's signals to pick from (shorter prompt, no query writing) and the fetch fills
the recipe's templates.

```yaml
id: victoriametrics
match: [query_range, series]          # the source exposes all these tools
shape: series                         # optional; detection is the fallback
request:
  tool: query_range
  arguments: { query: "{query}", start: "{start}", end: "{end}", step: "{step}" }
  window_points: 300
escape: promql_regex                  # closed list in core: promql_regex, logsql_string, lucene_term
signals:
  errors:   ['sum by (__name__) ({__name__=~"{name}.*(error|fail|failed).*"})']
  restarts: ['kube_pod_container_status_restarts_total{pod=~"{name}.*"}']
patterns:                             # optional, logs only: every message pattern of a proven selector, for `activity`
  { tool: query, arguments: { query: "{query} | collapse_nums | stats by (_msg) count() basile_count, ...", start: "{start}", end: "{end}" } }
sweep:                                # optional; used when the plan names no system
  request: { tool: stats_query_range, arguments: { query: "{query}", start: "{start}", end: "{end}", step: "{step}" } }
  signals:
    restarts: ['sum by (namespace, pod) (increase(kube_pod_container_status_restarts_total[5m])) > 0']
widening:                             # optional, logs only
  field_names:  { tool: stream_field_names,  arguments: { query: "*", start: "{start}", end: "{end}" } }
  field_values: { tool: stream_field_values, arguments: { query: "*", field: "{field}", start: "{start}", end: "{end}" } }
  field_keywords: [container, app, service, job, pod]
  selector: '{{field}="{value}"}'
```

Rules:
- Placeholders: `{name}`, `{query}`, `{start}`, `{end}`, `{step}`, `{limit}`, `{field}`, `{value}`.
  Any other `{...}` rejects the recipe at load. Literal braces are doubled.
- Values from the plan (`{name}`, `{value}`, keywords) pass through the recipe's escaper, which
  is Rust code from a closed list, so a recipe cannot open an injection.
- A recipe is validated when it loads and is never half-applied.
- `sweep` queries cover every series or stream of the source, so each aggregates on the server
  and keeps only what is off (`> 0`, `stats by`): a raw query over everything is cut at capture
  and loses most of it. `sweep.request` defaults to `request`.
- Built-in recipes ship embedded (`crates/precinct/recipes/*.yaml`, `include_str!`): the current
  VictoriaMetrics and VictoriaLogs templates, byte for byte (the existing `limier.rs` tests run
  against them unchanged).
- Recipes are managed in the administration: a platform admin lists them, adds one, edits it
  or disables it. They are stored in a table; built-ins are seeded from the embedded files and
  can be disabled but not deleted. A save goes through `policy::can`, is validated by the same
  loader (an invalid recipe is refused with the reason, never stored), and is audited.
- Recipes are platform-wide, not per team: an MCP server for a product answers the same way for
  every team.

## 4. Order

1. Generic path. It makes Elasticsearch (simulator), Kubernetes and alert MCP servers usable by
   Limier without any recipe.
2. Measure on the simulator with its answer key: generic path vs the current templates on
   VictoriaMetrics and VictoriaLogs (root cause found, evidence cited, tokens).
3. Move the current templates to recipes. If step 2 shows the generic path is as good, delete
   them instead.
