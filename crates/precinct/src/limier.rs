//! Pure part of Limier: deterministic MCP argument construction and listing-result parsing.
//!
//! Metrics templates assume kube-state-metrics and cAdvisor metric names on Kubernetes,
//! except `Activity`, which matches any metric whose name contains the entity.

use basile_domain::plan::{Signal, Window, regex_literal};
use basile_forensics::{PATTERN_COUNT, PATTERN_LAST, SIMILAR_MIN, similar};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};

/// Which adapter a source gets, read from the tool names it offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Metrics,
    Logs,
}

/// `Metrics` when the tools include "query_range" and "series"; else `Logs` when they include
/// "query", "hits" and "stream_field_values"; else None.
pub fn backend(tools: &[&str]) -> Option<Backend> {
    if tools.contains(&"query_range") && tools.contains(&"series") {
        return Some(Backend::Metrics);
    }
    if tools.contains(&"query") && tools.contains(&"hits") && tools.contains(&"stream_field_values")
    {
        return Some(Backend::Logs);
    }
    None
}

/// One source request.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub tool: String,
    pub arguments: Value,
    pub signal: Signal,
}

/// Labels whose value often carries a workload name when the metric name does not.
pub const NAME_LABELS: [&str; 9] = [
    "namespace",
    "exported_namespace",
    "pod",
    "container",
    "job",
    "exported_job",
    "service",
    "app",
    "persistentvolumeclaim",
];
/// Metrics points per series in the window.
pub const MAX_POINTS: i64 = 300;
/// Lines per logs query.
pub const LOG_LIMIT: u64 = 1000;
/// Buckets of a hits request.
pub const HITS_BUCKETS: i64 = 48;
/// Stream fields listed when widening.
pub const MAX_FIELDS: usize = 4;
/// Candidate selectors returned when widening.
pub const MAX_CANDIDATES: usize = 3;

/// Step in whole seconds so the window holds at most `buckets` steps: ceil(len / buckets), at least 1, formatted "<n>s".
pub fn step(window: &Window, buckets: i64) -> String {
    let secs = (window.end - window.start).num_seconds();
    if secs <= 0 || buckets <= 0 {
        return "1s".to_string();
    }
    let step = if buckets >= secs {
        1
    } else {
        (secs + buckets - 1) / buckets
    };
    format!("{step}s")
}

/// Metrics requests for one entity and signal. `alias` is a full selector already checked by the caller (not bare); only `Activity` uses it.
pub fn metrics_requests(
    name: &str,
    alias: Option<&str>,
    signal: Signal,
    window: &Window,
) -> Vec<Request> {
    let n = regex_literal(name);
    let queries = match signal {
        Signal::Errors => vec![format!(
            "sum by (__name__) ({{__name__=~\"{n}.*(error|fail|failed).*\"}})"
        )],
        Signal::Restarts => vec![format!(
            "kube_pod_container_status_restarts_total{{pod=~\"{n}.*\"}}"
        )],
        Signal::Jobs => vec![
            format!("kube_job_status_failed{{job_name=~\"{n}.*\"}}"),
            format!("kube_job_status_succeeded{{job_name=~\"{n}.*\"}}"),
            format!("kube_cronjob_status_last_schedule_time{{cronjob=~\"{n}.*\"}}"),
        ],
        Signal::Saturation => vec![
            format!("container_memory_working_set_bytes{{pod=~\"{n}.*\"}}"),
            format!("rate(container_cpu_usage_seconds_total{{pod=~\"{n}.*\"}}[5m])"),
        ],
        Signal::Availability => vec![
            format!("up{{job=~\"{n}.*\"}}"),
            format!("kube_pod_status_phase{{pod=~\"{n}.*\", phase!=\"Running\"}}"),
        ],
        Signal::Activity => vec![match alias {
            Some(alias) => alias.to_string(),
            None => std::iter::once(format!("{{__name__=~\".*{n}.*\"}}"))
                .chain(
                    NAME_LABELS
                        .iter()
                        .map(|label| format!(" or {{{label}=~\"(?i).*{n}.*\"}}")),
                )
                .collect::<Vec<_>>()
                .join(""),
        }],
    };
    queries
        .into_iter()
        .map(|query| Request {
            tool: "query_range".to_string(),
            arguments: metric_arguments(&query, window),
            signal,
        })
        .collect()
}

/// Message patterns kept by `patterns_request`, rarest first.
pub const MAX_PATTERNS: usize = 200;

/// Every message pattern of a selector over the window, counted server-side, with its first and
/// last occurrence. Signal words miss the context of an incident (a night batch that filled a
/// disk logs at info level); this reaches it without reading every line.
pub fn patterns_request(selector: &str, window: &Window) -> Request {
    Request {
        tool: "query".to_string(),
        arguments: json!({
            "query": format!(
                "{selector} | collapse_nums | stats by (_msg) count() {PATTERN_COUNT}, min(_time) _time, max(_time) {PATTERN_LAST} | sort by ({PATTERN_COUNT}) | limit {MAX_PATTERNS}"
            ),
            "start": ts(window.start),
            "end": ts(window.end),
        }),
        signal: Signal::Activity,
    }
}

/// Logs requests for one selector (a LogsQL filter already proven or built by `candidates`) and signal.
pub fn logs_requests(selector: &str, signal: Signal, window: &Window) -> Vec<Request> {
    // Word filters are case-sensitive in LogsQL; real lines say ERROR, Error, PANIC, FATAL.
    let signal_part = match signal {
        Signal::Errors => Some(
            "(i(error) OR i(fail*) OR i(exception) OR i(panic) OR i(fatal) OR i(timeout) OR i(\"timed out\") OR i(terminat*) OR i(kill*))",
        ),
        Signal::Restarts => Some("(i(restart) OR i(\"Back-off\") OR i(OOMKilled))"),
        Signal::Jobs => Some("(i(started) OR i(finished) OR i(completed) OR i(failed))"),
        Signal::Activity => None,
        Signal::Saturation | Signal::Availability => return Vec::new(),
    };
    let mut parts = Vec::new();
    if !selector.is_empty() {
        parts.push(selector.to_string());
    }
    if let Some(part) = signal_part {
        parts.push(part.to_string());
    }
    let query = parts.join(" ");
    match signal {
        Signal::Activity => vec![Request {
            tool: "hits".to_string(),
            arguments: json!({
                "query": query,
                "start": ts(window.start),
                "end": ts(window.end),
                "step": step(window, HITS_BUCKETS)
            }),
            signal,
        }],
        _ => vec![Request {
            tool: "query".to_string(),
            arguments: json!({
                "query": query,
                "start": ts(window.start),
                "end": ts(window.end),
                "limit": LOG_LIMIT
            }),
            signal,
        }],
    }
}

/// The same request over `window.baseline()` (only start and end change).
pub fn baseline(request: &Request, window: &Window) -> Request {
    let base = window.baseline();
    let arguments = match request.arguments.as_object() {
        Some(object) => {
            let mut object = object.clone();
            object.insert("start".into(), Value::String(ts(base.start)));
            object.insert("end".into(), Value::String(ts(base.end)));
            Value::Object(object)
        }
        None => request.arguments.clone(),
    };
    Request {
        tool: request.tool.clone(),
        arguments,
        signal: request.signal,
    }
}

/// Widening, logs: list the stream field names over the window.
pub fn field_names_request(window: &Window) -> Request {
    Request {
        tool: "stream_field_names".to_string(),
        arguments: json!({
            "query": "*",
            "start": ts(window.start),
            "end": ts(window.end)
        }),
        signal: Signal::Activity,
    }
}

/// Field names from a `stream_field_names` result whose name contains (case-insensitive) one of
/// "container", "app", "service", "job", "pod", "unit" (systemd journal), ordered by that keyword order then result order;
/// names must match [A-Za-z0-9_.-]{1,128}; at most MAX_FIELDS. Unparsable input gives an empty list.
///
/// Namespace fields are ignored even when they contain "pod".
pub fn pick_fields(raw: &str) -> Vec<String> {
    let mut scored = Vec::new();
    for (index, name) in listing_values(raw).into_iter().enumerate() {
        if !valid_field_name(&name) {
            continue;
        }
        if let Some(keyword) = pick_keyword_index(&name) {
            scored.push((keyword, index, name));
        }
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(MAX_FIELDS)
        .map(|(_, _, name)| name)
        .collect()
}

/// Widening, logs: list the values of one stream field over the window.
pub fn field_values_request(field: &str, window: &Window) -> Request {
    Request {
        tool: "stream_field_values".to_string(),
        arguments: json!({
            "query": "*",
            "field": field,
            "start": ts(window.start),
            "end": ts(window.end)
        }),
        signal: Signal::Activity,
    }
}

/// Selectors `{<field>="<value>"}` for the values of a `stream_field_values` result whose `similar(name, value)` is at least
/// SIMILAR_MIN, best score first (ties: result order), at most MAX_CANDIDATES. Values longer than 256 chars or holding a
/// control character are dropped; `\` and `"` in a value are escaped. A field failing the pick_fields name rule gives none.
pub fn candidates(raw: &str, field: &str, name: &str) -> Vec<String> {
    if !valid_field_name(field) {
        return Vec::new();
    }
    let mut scored = Vec::new();
    for (index, value) in listing_values(raw).into_iter().enumerate() {
        if value.chars().count() > 256 {
            continue;
        }
        if value.chars().any(char::is_control) {
            continue;
        }
        let score = similar(name, &value);
        if score >= SIMILAR_MIN {
            scored.push((score, index, value));
        }
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(MAX_CANDIDATES)
        .map(|(_, _, value)| format!("{{{}=\"{}\"}}", field, escape_logs_string(&value)))
        .collect()
}

/// Plain log fields matched by one probe.
pub const MAX_PLAIN_FIELDS: usize = 8;

/// Widening probe: list all field names (not only stream fields) over the window.
pub fn plain_field_names_request(window: &Window) -> Request {
    Request {
        tool: "field_names".into(),
        arguments: json!({
            "query": "*",
            "start": ts(window.start),
            "end": ts(window.end),
        }),
        signal: Signal::Activity,
    }
}

/// Pick workload-identifier-like plain field names from a field_names response, in response order, deduplicated and capped.
pub fn pick_plain_fields(raw: &str) -> Vec<String> {
    let mut out = Vec::new();

    for value in listing_values(raw) {
        if !valid_field_name(&value) {
            continue;
        }

        if value.starts_with('_') {
            continue;
        }

        let lower = value.to_lowercase();
        let interesting = [
            "namespace",
            "pod",
            "container",
            "app",
            "service",
            "job",
            "unit",
        ]
        .iter()
        .any(|needle| lower.contains(needle));

        if interesting && out.len() < MAX_PLAIN_FIELDS && !out.contains(&value) {
            out.push(value);
        }
    }

    out
}

/// A LogsQL filter matching lines where any of `fields` contains `name`, case-insensitive; renamed copies of a field across teams are matched by the same probe.
pub fn plain_selector(fields: &[String], name: &str) -> Option<String> {
    if fields.is_empty() || name.is_empty() {
        return None;
    }

    let pattern = escape_logs_string(&format!("(?i){}", regex_literal(name)));

    let terms: Vec<String> = fields
        .iter()
        .filter(|field| valid_field_name(field.as_str()))
        .map(|field| format!("\"{}\":~\"{}\"", field, pattern))
        .collect();

    if terms.is_empty() {
        None
    } else {
        Some(format!("({})", terms.join(" OR ")))
    }
}

/// Last resort: match `_msg` containing `name`, case-insensitive.
pub fn full_text_selector(name: &str) -> Option<String> {
    if name.is_empty() {
        return None;
    }

    let pattern = escape_logs_string(&format!("(?i){}", regex_literal(name)));
    Some(format!("~\"{}\"", pattern))
}

fn ts(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn metric_arguments(query: &str, window: &Window) -> Value {
    json!({
        "query": query,
        "start": ts(window.start),
        "end": ts(window.end),
        "step": step(window, MAX_POINTS)
    })
}

fn escape_logs_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn listing_values(raw: &str) -> Vec<String> {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(values) = value.get("values").and_then(Value::as_array) else {
        return Vec::new();
    };
    values
        .iter()
        .filter_map(|item| {
            item.get("value")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect()
}

fn valid_field_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'.' | b'-'))
}

fn pick_keyword_index(name: &str) -> Option<usize> {
    let lower = name.to_lowercase();
    // Namespace fields are not widening candidates even when they contain "pod".
    if lower.contains("namespace") {
        return None;
    }
    ["container", "app", "service", "job", "pod", "unit"]
        .iter()
        .position(|keyword| lower.contains(keyword))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn window() -> Window {
        let start = DateTime::parse_from_rfc3339("2026-11-11T20:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let end = DateTime::parse_from_rfc3339("2026-11-12T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        Window { start, end }
    }

    #[test]
    fn backend_is_read_from_tools() {
        assert_eq!(
            backend(&["query", "query_range", "series", "metrics", "labels"]),
            Some(Backend::Metrics)
        );
        assert_eq!(
            backend(&["query", "hits", "stream_field_values", "field_names"]),
            Some(Backend::Logs)
        );
        assert_eq!(backend(&["query_prometheus", "query_loki_logs"]), None);
    }

    #[test]
    fn step_bounds_points() {
        let w = window();
        assert_eq!(step(&w, MAX_POINTS), "192s");
        assert_eq!(step(&w, HITS_BUCKETS), "1200s");
        let ten = Window {
            start: w.start,
            end: w.start + Duration::seconds(10),
        };
        assert_eq!(step(&ten, MAX_POINTS), "1s");
    }

    #[test]
    fn metrics_requests_are_exact() {
        let w = window();
        let errors = metrics_requests("kopia", None, Signal::Errors, &w);
        assert_eq!(
            errors,
            vec![Request {
                tool: "query_range".to_string(),
                arguments: json!({
                    "query": "sum by (__name__) ({__name__=~\"kopia.*(error|fail|failed).*\"})",
                    "start": "2026-11-11T20:00:00Z",
                    "end": "2026-11-12T12:00:00Z",
                    "step": "192s"
                }),
                signal: Signal::Errors
            }]
        );

        let jobs = metrics_requests("kopia", None, Signal::Jobs, &w);
        assert_eq!(jobs.len(), 3);

        let dotted = metrics_requests("a.b", None, Signal::Restarts, &w);
        let query = dotted[0].arguments["query"].as_str().unwrap();
        assert!(query.contains(r"a\.b"));
    }

    #[test]
    fn activity_uses_the_alias_when_known() {
        let w = window();
        let alias = metrics_requests("kopia", Some("{job=\"kopia\"}"), Signal::Activity, &w);
        assert_eq!(alias[0].arguments["query"], json!("{job=\"kopia\"}"));
    }

    #[test]
    fn logs_requests_are_exact() {
        let w = window();
        let selector = r#"{kubernetes.container_name="kopia"}"#;

        let errors = logs_requests(selector, Signal::Errors, &w);
        assert_eq!(
            errors,
            vec![Request {
                tool: "query".to_string(),
                arguments: json!({
                    "query": r#"{kubernetes.container_name="kopia"} (i(error) OR i(fail*) OR i(exception) OR i(panic) OR i(fatal) OR i(timeout) OR i("timed out") OR i(terminat*) OR i(kill*))"#,
                    "start": "2026-11-11T20:00:00Z",
                    "end": "2026-11-12T12:00:00Z",
                    "limit": 1000
                }),
                signal: Signal::Errors
            }]
        );

        let activity = logs_requests(selector, Signal::Activity, &w);
        assert_eq!(
            activity,
            vec![Request {
                tool: "hits".to_string(),
                arguments: json!({
                    "query": selector,
                    "start": "2026-11-11T20:00:00Z",
                    "end": "2026-11-12T12:00:00Z",
                    "step": "1200s"
                }),
                signal: Signal::Activity
            }]
        );

        assert!(logs_requests(selector, Signal::Saturation, &w).is_empty());
    }

    #[test]
    fn patterns_request_is_exact() {
        let request = patterns_request(r#"{app="kopia"}"#, &window());
        assert_eq!(
            request.arguments,
            json!({
                "query": r#"{app="kopia"} | collapse_nums | stats by (_msg) count() basile_count, min(_time) _time, max(_time) basile_last | sort by (basile_count) | limit 200"#,
                "start": "2026-11-11T20:00:00Z",
                "end": "2026-11-12T12:00:00Z"
            })
        );
    }

    #[test]
    fn baseline_shifts_only_the_window() {
        let w = window();
        let request = metrics_requests("kopia", None, Signal::Errors, &w)[0].clone();
        let base = baseline(&request, &w);
        assert_eq!(base.arguments["start"], json!("2026-11-11T04:00:00Z"));
        assert_eq!(base.arguments["end"], json!("2026-11-11T20:00:00Z"));
        assert_eq!(base.tool, request.tool);
        assert_eq!(base.signal, request.signal);
        assert_eq!(base.arguments["query"], request.arguments["query"]);
        assert_eq!(base.arguments["step"], request.arguments["step"]);
    }

    #[test]
    fn fields_are_picked_by_keyword() {
        let raw = r#"{
            "values": [
                {"value": "_msg", "hits": 1},
                {"value": "kubernetes.pod_name", "hits": 2},
                {"value": "kubernetes.container_name", "hits": 3},
                {"value": "kubernetes.pod_namespace", "hits": 4},
                {"value": "app", "hits": 5},
                {"value": "bad field\"}", "hits": 6}
            ]
        }"#;
        assert_eq!(
            pick_fields(raw),
            vec![
                "kubernetes.container_name".to_string(),
                "app".to_string(),
                "kubernetes.pod_name".to_string()
            ]
        );
    }

    #[test]
    fn systemd_journal_unit_is_picked() {
        let raw = r#"{"values":[{"value":"host","hits":49},{"value":"unit","hits":49}]}"#;
        assert_eq!(pick_fields(raw), vec!["unit".to_string()]);
    }

    #[test]
    fn candidates_are_scored_and_escaped() {
        let long = "x".repeat(300);
        let raw = json!({
            "values": [
                {"value": "kopia", "hits": 1},
                {"value": "kopia-backup", "hits": 2},
                {"value": "grafana", "hits": 3},
                {"value": "kop\"ia} | delete", "hits": 4},
                {"value": long, "hits": 5}
            ]
        })
        .to_string();

        let out = candidates(&raw, "kubernetes.container_name", "kopia");
        assert_eq!(
            out.first().map(String::as_str),
            Some(r#"{kubernetes.container_name="kopia"}"#)
        );
        assert!(out.len() <= MAX_CANDIDATES);
        assert!(!out.iter().any(|s| s.contains("grafana")));
        assert!(out.iter().all(|s| {
            let Some(inner) = s
                .strip_prefix("{kubernetes.container_name=\"")
                .and_then(|rest| rest.strip_suffix("\"}"))
            else {
                return false;
            };
            !has_unescaped_quote(inner)
        }));

        assert!(candidates("not json", "kubernetes.container_name", "kopia").is_empty());
        assert!(candidates(&raw, "bad field", "kopia").is_empty());
    }

    #[test]
    fn real_results_parse() {
        let metrics_raw = r#"{"status":"success","data":{"resultType":"matrix","result":[{"metric":{"__name__":"kopia_backup_run_success"},"values":[[1794462000,"1"],[1794462300,"0"],[1794462600,"0"],[1794462900,"0"],[1794463200,"0"],[1794463500,"0"],[1794463800,"0"],[1794464100,"0"],[1794464400,"0"],[1794464700,"0"],[1794465000,"0"],[1794465300,"0"],[1794465600,"0"],[1794465900,"0"],[1794466200,"0"],[1794466500,"0"],[1794466800,"0"],[1794467100,"0"],[1794467400,"0"],[1794467700,"0"],[1794468000,"0"],[1794468300,"0"],[1794468600,"0"],[1794472200,"0"],[1794472500,"0"],[1794472800,"0"],[1794473100,"0"],[1794473400,"0"],[1794473700,"0"],[1794474000,"0"],[1794474300,"0"],[1794474600,"0"],[1794474900,"0"],[1794475200,"0"],[1794475500,"0"],[1794475800,"0"],[1794476100,"0"],[1794476400,"0"],[1794476700,"0"],[1794477000,"0"],[1794477300,"0"],[1794477600,"0"],[1794477900,"0"],[1794478200,"0"],[1794478500,"0"]]}]},"stats":{"seriesFetched": "1","executionTimeMsec":4}}"#;

        let logs_raw = r#"{"_msg":"logger=context userId=2 orgId=1 uname=tony t=2026-11-11T23:34:20.113067104Z level=info msg=\"Request Completed\" method=POST path=/api/ds/query status=499 remote_addr=192.168.1.174 time_ms=12 duration=12.476894ms size=91 referer=\"https://grafana.nas.iks-homelab.ovh/d/kopia-backups/sauvegardes-kopia?from=now-30d&refresh=5m&timezone=browser&to=now\" handler=/api/ds/query status_source=server errorReason=\"Client closed request\" errorMessageID=plugin.requestCanceled error=\"client: query data request canceled: Failed to query data: rpc error: code = Canceled desc = context canceled\"","_stream":"{kubernetes.container_name=\"grafana\",kubernetes.pod_name=\"monitoring-grafana-7b8dbf9f6-s8tff\",kubernetes.pod_namespace=\"monitoring\"}","_stream_id":"000000000000000069a9d0f89ba251764b7a8eb58f1e52b6","_time":"2026-11-11T23:34:20.113145942Z","file":"/var/log/pods/monitoring_monitoring-grafana-7b8dbf9f6-s8tff_10df68f0-a8b0-4c3e-9b78-fc01331aa70c/grafana/5.log","kubernetes.container_id":"containerd://aa2183132e17f8e6668d97b9a9e9140dc715bc4dcc69ec4dccaf5c1db15a8471","kubernetes.container_image":"docker.io/grafana/grafana:13.2.3-distroless","kubernetes.container_image_id":"docker.io/grafana/grafana@sha256:202e5d5b3f8499e70ccac7991eea6d7da72d2790eb2e0597e7987acf724e7180","kubernetes.container_name":"grafana","kubernetes.namespace_labels.kubernetes.io/metadata.name":"monitoring","kubernetes.node_labels.beta.kubernetes.io/arch":"amd64","kubernetes.node_labels.beta.kubernetes.io/instance-type":"k3s","kubernetes.node_labels.beta.kubernetes.io/os":"linux","kubernetes.node_labels.kubernetes.io/arch":"amd64","kubernetes.node_labels.kubernetes.io/hostname":"tnas","kubernetes.node_labels.kubernetes.io/os":"linux","kubernetes.node_labels.node-role.kubernetes.io/control-plane":"true","kubernetes.node_labels.node.kubernetes.io/instance-type":"k3s","kubernetes.pod_annotations.checksum/config":"d9fb7920337349dc97ce4f88440800c06a87413ba24b5c6e3c35567c3eb30253","kubernetes.pod_annotations.checksum/dashboards-json-config":"71d93fdcb1f73f62508aa767263c80a989fb919d78aa21c500843680d1595daf","kubernetes.pod_annotations.checksum/sc-dashboard-provider-config":"b2f3c95464e81680d824870f7d49243d25e6e8f6b3af7b99f5ebf15bb379cc51","kubernetes.pod_annotations.kubectl.kubernetes.io/default-container":"grafana","kubernetes.pod_annotations.kubectl.kubernetes.io/restartedAt":"2026-11-11T09:50:49+01:00","kubernetes.pod_ip":"10.42.0.103","kubernetes.pod_ips":"[\"10.42.0.103\"]","kubernetes.pod_labels.app.kubernetes.io/instance":"monitoring","kubernetes.pod_labels.app.kubernetes.io/name":"grafana","kubernetes.pod_labels.app.kubernetes.io/version":"13.2.3","kubernetes.pod_labels.helm.sh/chart":"grafana-13.2.8","kubernetes.pod_labels.pod-template-hash":"7b8dbf9f6","kubernetes.pod_name":"monitoring-grafana-7b8dbf9f6-s8tff","kubernetes.pod_namespace":"monitoring","kubernetes.pod_node_name":"tnas","kubernetes.pod_owner":"ReplicaSet/monitoring-grafana-7b8dbf9f6","kubernetes.pod_uid":"10df68f0-a8b0-4c3e-9b78-fc01331aa70c","source_type":"kubernetes_logs","stream":"stdout"}
{"_msg":"logger=context userId=2 orgId=1 uname=tony t=2026-11-11T23:34:20.112648224Z level=info msg=\"Request Completed\" method=POST path=/api/ds/query status=499 remote_addr=192.168.1.174 time_ms=16 duration=16.872351ms size=91 referer=\"https://grafana.nas.iks-homelab.ovh/d/kopia-backups/sauvegardes-kopia?from=now-30d&refresh=5m&timezone=browser&to=now\" handler=/api/ds/query status_source=server errorReason=\"Client closed request\" errorMessageID=plugin.requestCanceled error=\"client: query data request canceled: Failed to query data: rpc error: code = Canceled desc = context canceled\"","_stream":"{kubernetes.container_name=\"grafana\",kubernetes.pod_name=\"monitoring-grafana-7b8dbf9f6-s8tff\",kubernetes.pod_namespace=\"monitoring\"}","_stream_id":"000000000000000069a9d0f89ba251764b7a8eb58f1e52b6","_time":"2026-11-11T23:34:20.112850783Z","file":"/var/log/pods/monitoring_monitoring-grafana-7b8dbf9f6-s8tff_10df68f0-a8b0-4c3e-9b78-fc01331aa70c/grafana/5.log","kubernetes.container_id":"containerd://aa2183132e17f8e6668d97b9a9e9140dc715bc4dcc69ec4dccaf5c1db15a8471","kubernetes.container_image":"docker.io/grafana/grafana:13.2.3-distroless","kubernetes.container_image_id":"docker.io/grafana/grafana@sha256:202e5d5b3f8499e70ccac7991eea6d7da72d2790eb2e0597e7987acf724e7180","kubernetes.container_name":"grafana","kubernetes.namespace_labels.kubernetes.io/metadata.name":"monitoring","kubernetes.node_labels.beta.kubernetes.io/arch":"amd64","kubernetes.node_labels.beta.kubernetes.io/instance-type":"k3s","kubernetes.node_labels.beta.kubernetes.io/os":"linux","kubernetes.node_labels.kubernetes.io/arch":"amd64","kubernetes.node_labels.kubernetes.io/hostname":"tnas","kubernetes.node_labels.kubernetes.io/os":"linux","kubernetes.node_labels.node-role.kubernetes.io/control-plane":"true","kubernetes.node_labels.node.kubernetes.io/instance-type":"k3s","kubernetes.pod_annotations.checksum/config":"d9fb7920337349dc97ce4f88440800c06a87413ba24b5c6e3c35567c3eb30253","kubernetes.pod_annotations.checksum/dashboards-json-config":"71d93fdcb1f73f62508aa767263c80a989fb919d78aa21c500843680d1595daf","kubernetes.pod_annotations.checksum/sc-dashboard-provider-config":"b2f3c95464e81680d824870f7d49243d25e6e8f6b3af7b99f5ebf15bb379cc51","kubernetes.pod_annotations.kubectl.kubernetes.io/default-container":"grafana","kubernetes.pod_annotations.kubectl.kubernetes.io/restartedAt":"2026-11-11T09:50:49+01:00","kubernetes.pod_ip":"10.42.0.103","kubernetes.pod_ips":"[\"10.42.0.103\"]","kubernetes.pod_labels.app.kubernetes.io/instance":"monitoring","kubernetes.pod_labels.app.kubernetes.io/name":"grafana","kubernetes.pod_labels.app.kubernetes.io/version":"13.2.3","kubernetes.pod_labels.helm.sh/chart":"grafana-13.2.8","kubernetes.pod_labels.pod-template-hash":"7b8dbf9f6","kubernetes.pod_name":"monitoring-grafana-7b8dbf9f6-s8tff","kubernetes.pod_namespace":"monitoring","kubernetes.pod_node_name":"tnas","kubernetes.pod_owner":"ReplicaSet/monitoring-grafana-7b8dbf9f6","kubernetes.pod_uid":"10df68f0-a8b0-4c3e-9b78-fc01331aa70c","source_type":"kubernetes_logs","stream":"stdout"}"#;

        let limits = basile_forensics::Limits {
            unknown: &[],
            not_run: &[],
            failed: &[],
            unverified: &[],
        };

        let metrics_fetched = basile_forensics::Fetched {
            source: "metrics",
            subject: "kopia",
            signal: Signal::Activity.as_str(),
            evidence: 0,
            raw: metrics_raw,
            baseline: None,
        };
        let metrics_brief = basile_forensics::brief("kopia", &[metrics_fetched], &limits);
        assert!(metrics_brief.contains("kopia_backup_run_success"));
        assert!(metrics_brief.contains("largest step 1->0"));

        let logs_fetched = basile_forensics::Fetched {
            source: "logs",
            subject: "kopia",
            signal: Signal::Activity.as_str(),
            evidence: 0,
            raw: logs_raw,
            baseline: None,
        };
        let logs_brief = basile_forensics::brief("kopia", &[logs_fetched], &limits);
        assert!(logs_brief.contains("2 lines, "));
    }

    #[test]
    fn activity_query_also_matches_name_labels() {
        let requests = metrics_requests("immich", None, Signal::Activity, &window());
        assert_eq!(requests.len(), 1);

        let query = requests[0].arguments["query"].as_str().unwrap();
        assert!(query.starts_with(r#"{__name__=~".*immich.*"} or {namespace=~"(?i).*immich.*"}"#));
        assert!(query.contains(r#" or {persistentvolumeclaim=~"(?i).*immich.*"}"#));
        assert_eq!(query.matches(" or ").count(), 9);
    }

    #[test]
    fn plain_fields_are_picked() {
        let raw = r#"{"values":[{"value":"_msg"},{"value":"level"},{"value":"kubernetes.namespace_name"},{"value":"kubernetes.pod_name"},{"value":"k8s.pod"},{"value":"bad\"name"},{"value":"host"}]}"#;

        assert_eq!(
            pick_plain_fields(raw),
            vec![
                "kubernetes.namespace_name".to_string(),
                "kubernetes.pod_name".to_string(),
                "k8s.pod".to_string(),
            ]
        );

        assert!(pick_plain_fields("not json").is_empty());
    }

    #[test]
    fn plain_selector_is_exact() {
        let fields = vec!["kubernetes.namespace_name".to_string(), "pod".to_string()];

        assert_eq!(
            plain_selector(&fields, "immich"),
            Some(
                r#"("kubernetes.namespace_name":~"(?i)immich" OR "pod":~"(?i)immich")"#.to_string()
            )
        );

        assert_eq!(plain_selector(&[], "immich"), None);
        assert_eq!(plain_selector(&fields, ""), None);
    }

    #[test]
    fn hostile_names_stay_inside_the_string() {
        let name = r#"a" OR * OR "b\"#;

        assert_eq!(
            plain_selector(&["pod".to_string()], name),
            Some(r#"("pod":~"(?i)a\" OR * OR \"b\\")"#.to_string())
        );

        assert_eq!(
            full_text_selector(name),
            Some(r#"~"(?i)a\" OR * OR \"b\\""#.to_string())
        );

        assert_eq!(
            full_text_selector("kopia.x"),
            Some(r#"~"(?i)kopia\\.x""#.to_string())
        );
    }

    fn has_unescaped_quote(value: &str) -> bool {
        let mut previous = None;
        for ch in value.chars() {
            if ch == '"' && previous != Some('\\') {
                return true;
            }
            previous = Some(ch);
        }
        false
    }
}
