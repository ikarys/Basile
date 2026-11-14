# Limier adapters as plugins

Status: draft, waiting for the maintainer's choice of form (section 3).

## 1. Why

Every company and team runs its own observability stack. Today `crates/precinct/src/limier.rs`
hardcodes two of them:
- VictoriaMetrics, as PromQL templates over the `query_range` tool;
- VictoriaLogs, as LogsQL templates over `query`, `hits` and `stream_field_*`.

Adding Loki, Elasticsearch, Datadog, Kubernetes events or an alert manager this way means a core
change and a release. Sources that no adapter knows fall back to the free tool loop, which costs
about 4x the tokens (measured in the pipeline spec, section 10).

## 2. What an adapter is today

All of it is data except four things:

| Part | Today | Data or code |
|---|---|---|
| Match | the source exposes tools X, Y, Z | data |
| Query per signal | a template with `{name}` per `Signal` | data |
| Request | tool name and argument names (`query`, `start`, `end`, `step`, `limit`) | data |
| Escaping | PromQL regex literal, LogsQL string | code (security) |
| Widening | list field names, pick by keyword, list values, rank by similarity | data (tool names, keyword list) plus core code (similarity) |
| Result shape | series, log lines, or records, read by `forensics::reduce` | data (which parser) |
| Baseline | the same request with `start` and `end` moved | data (argument names) |

The code parts are small and closed: a few escapers and three result parsers. Neither depends on
the vendor.

## 3. Options

1. **Declarative manifest (recommended).** The plugin is an MCP server, the team's own code in
   any language, plus an adapter manifest (YAML) that maps its tools onto Limier's needs.
   - Placeholders are filled only through an escaper that the manifest names from a closed list in
     core, so a manifest cannot open an injection.
   - Built-in manifests for VictoriaMetrics and VictoriaLogs ship embedded (`include_str!`).
   - Admins add others without recompiling, from a mounted directory or the database, edited in
     the Sources page.
2. **WASM plugins.** Arbitrary adapter code in a sandbox. This needs a runtime (wasmtime, about 10 MB
   and a large attack surface) and a host ABI to maintain. All of it would only produce the request
   arguments, which a template already does.
3. **External adapter process.** A sidecar that translates. That is what an MCP server already is,
   so it adds no new boundary.

Option 1 keeps the code boundary where it already is (MCP) and makes the vendor part plain data.

## 4. Manifest (option 1)

```yaml
id: victoriametrics
shape: series            # series | logs | records: which forensics parser reads the result
match: [query_range, series]
request:
  tool: query_range
  arguments: { query: "{query}", start: "{start}", end: "{end}", step: "{step}" }
  window_points: 300     # step = window / window_points
escape: promql_regex     # closed list: promql_regex, logsql_string, lucene_term, none_numeric
signals:
  errors:   ['sum by (__name__) ({__name__=~"{name}.*(error|fail|failed).*"})']
  restarts: ['kube_pod_container_status_restarts_total{pod=~"{name}.*"}']
  # a signal left out is simply not fetched from this source
widening:                # optional, logs only
  field_names: { tool: stream_field_names, arguments: { query: "*", start: "{start}", end: "{end}" } }
  field_values: { tool: stream_field_values, arguments: { query: "*", field: "{field}", start: "{start}", end: "{end}" } }
  field_keywords: [container, app, service, job, pod]
  selector: '{{field}="{value}"}'
```

Rules:
- A source gets the first manifest whose `match` tools it all exposes. The source can also name a
  manifest explicitly.
- Placeholders are `{name}`, `{query}`, `{start}`, `{end}`, `{step}`, `{limit}`, `{field}` and
  `{value}`. Any other `{...}` makes the manifest invalid when it loads. Literal braces are doubled.
- Only `{name}`, `{value}` and keywords come from the plan, which is model output and therefore
  hostile. They pass through the named escaper, then the existing validators (`keywords_of`, entity
  names).
- A manifest is validated when it loads (schema, placeholders, escaper, shape). An invalid manifest
  is rejected with a message and never half-applied.
- Each manifest declares its unit and its conventions (`counter: true` to wrap in `rate()`, for
  example) only when a real adapter needs it. None does today.

## 5. What changes in code

- `limier.rs`: `Backend` and the template functions become a `Manifest` struct (serde) plus one
  function `requests(manifest, entity, signal, window, keywords)`. The escapers stay in Rust.
  `baseline`, `step`, `pick_fields` and `candidates` stay, parameterised by the manifest.
- `pipeline.rs`: chooses a manifest per source instead of a `Backend`.
- `forensics::reduce`: unchanged, since `shape` selects the parser that already exists.
- Built-in manifests: `crates/precinct/adapters/*.yaml`, embedded.
- Admin manifests: table `adapter(id, yaml, updated_by, updated_at)`, edited by the role that
  manages sources (`policy::can`). The audit records every change.
- Tests: the current `limier.rs` tests run unchanged against the embedded manifests (same requests,
  byte for byte). Escaper tests use hostile names. Load tests cover invalid manifests.

## 6. First plugins once this lands

- Kubernetes events and pod status (`shape: records`), through the kubernetes MCP server.
- Alerts that fired in the window (`shape: records`), through VictoriaMetrics `alerts` or Grafana
  `list_alert_groups`.
- Loki through Grafana `query_loki_logs` (`shape: logs`).

## 7. Open questions for the maintainer

- Option 1 (manifest) rather than WASM?
- Where do admin manifests live: a mounted directory (GitOps) or the database plus a UI (editable
  without a deploy)? The recommendation is the database: sources already live there, and edits get
  the audit trail.
