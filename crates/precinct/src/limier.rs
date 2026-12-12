//! Pure part of Limier: MCP argument construction from a recipe and listing-result parsing.
//!
//! The query templates live in the recipes (`crate::recipe`); this module only decides which
//! template serves which signal and how listing results become candidate selectors.

use basile_domain::plan::{Signal, TimeFields, Window, at_window};
use basile_forensics::{SIMILAR_MIN, similar};
use serde_json::Value;

use crate::recipe::{Recipe, Template, Widening, fill};

/// The first recipe whose matched tools the source all offers.
pub fn recipe_for<'a>(recipes: &'a [Recipe], tools: &[&str]) -> Option<&'a Recipe> {
    recipes.iter().find(|recipe| recipe.matches(tools))
}

/// One source request; `time` names the argument slots `baseline` moves.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub tool: String,
    pub arguments: Value,
    pub signal: Signal,
    pub time: Option<TimeFields>,
}

/// Stream fields listed when widening.
pub const MAX_FIELDS: usize = 4;
/// Candidate selectors returned when widening.
pub const MAX_CANDIDATES: usize = 3;
/// Plain log fields matched by one probe.
pub const MAX_PLAIN_FIELDS: usize = 8;

fn request(
    template: &Template,
    values: &[(&str, &str)],
    signal: Signal,
    window: &Window,
) -> Request {
    let rendered = template.render(values, window);
    Request {
        tool: rendered.tool,
        arguments: rendered.arguments,
        signal,
        time: rendered.time,
    }
}

/// Metrics requests for one entity and signal. `alias` is a full selector already checked by
/// the caller (not bare); only `Activity` uses it, in place of the recipe's queries.
pub fn metrics_requests(
    recipe: &Recipe,
    name: &str,
    alias: Option<&str>,
    signal: Signal,
    window: &Window,
) -> Vec<Request> {
    let name = recipe.name(name);
    let queries: Vec<String> = match (signal, alias) {
        (Signal::Activity, Some(alias)) => vec![alias.to_string()],
        _ => recipe
            .queries(signal)
            .iter()
            .map(|query| fill(query, &[("name", &name)]))
            .collect(),
    };
    queries
        .iter()
        .map(|query| request(&recipe.request, &[("query", query)], signal, window))
        .collect()
}

/// The silent-series requests of one entity: each is one point near the window's end holding
/// the series whose last sample is before the window's start. Asked with `activity` only, which
/// every plan carries; empty for another signal or when the recipe declares no `silent` section. The recipe's selector on the name is always asked, since an alias may name
/// a single series and hide its stopped siblings; an alias is asked too when it is one plain
/// selector, the only shape that can sit inside the recipe's rollup.
pub fn silent_requests(
    recipe: &Recipe,
    signal: &Signal,
    name: &str,
    alias: Option<&str>,
    window: &Window,
) -> Vec<Request> {
    let Some(silent) = recipe
        .silent
        .as_ref()
        .filter(|_| signal == &Signal::Activity)
    else {
        return Vec::new();
    };
    let since = window.start.unix_timestamp().to_string();
    let at = (window.end - time::Duration::seconds(i64::from(silent.lag))).max(window.start);
    let at = Window { start: at, end: at };
    let by_name = fill(&silent.selector, &[("name", &recipe.name(name))]);
    std::iter::once(by_name.as_str())
        .chain(alias.filter(|a| one_selector(a) && *a != by_name))
        .map(|selector| {
            let query = fill(&silent.query, &[("selector", selector), ("since", &since)]);
            request(&recipe.request, &[("query", &query)], Signal::Activity, &at)
        })
        .collect()
}

/// True for `name`, `name{...}` or `{...}` and nothing after: the only alias shapes that stay
/// one selector once placed inside a rollup. Guards against query injection through an alias,
/// which a model may have proposed: `x{a="b"}[1s]) or up or (y` would close the rollup early.
fn one_selector(text: &str) -> bool {
    let body =
        text.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | ':'));
    if body.is_empty() {
        return !text.is_empty();
    }
    if !body.starts_with('{') {
        return false;
    }
    let mut quote = None;
    let mut escaped = false;
    for (i, c) in body.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, c) {
            (Some(_), '\\') => escaped = true,
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            // A backtick string has no escapes; refusing it is simpler than a second mode.
            (None, '`') => return false,
            (None, '"' | '\'') => quote = Some(c),
            (None, '}') => return i + 1 == body.len(),
            (None, _) => {}
        }
    }
    false
}

/// Logs requests for one selector (a LogsQL filter already proven or built by `candidates`)
/// and signal: `Activity` uses the recipe's activity template on the bare selector, any other
/// signal gets one request per signal part. A signal without parts gives none.
pub fn logs_requests(
    recipe: &Recipe,
    selector: &str,
    signal: Signal,
    window: &Window,
) -> Vec<Request> {
    if signal == Signal::Activity {
        return recipe
            .activity
            .iter()
            .map(|template| request(template, &[("query", selector)], signal, window))
            .collect();
    }
    recipe
        .queries(signal)
        .iter()
        .map(|part| {
            let part = fill(part, &[]);
            let query = [selector, part.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            request(&recipe.request, &[("query", &query)], signal, window)
        })
        .collect()
}

/// Every message pattern of a proven selector over the window; none when the recipe has no
/// `patterns` template. Signal words miss the context of an incident (a night batch that filled
/// a disk logs at info level); this reaches it without reading every line.
pub fn patterns_requests(recipe: &Recipe, selector: &str, window: &Window) -> Vec<Request> {
    recipe
        .patterns
        .iter()
        .map(|template| request(template, &[("query", selector)], Signal::Activity, window))
        .collect()
}

/// Sweep requests for `signal` over every series or stream; none without a sweep section.
pub fn sweep_requests(recipe: &Recipe, signal: Signal, window: &Window) -> Vec<Request> {
    let Some(sweep) = &recipe.sweep else {
        return Vec::new();
    };
    let template = sweep.request.as_ref().unwrap_or(&recipe.request);
    sweep
        .signals
        .get(signal.as_str())
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|query| request(template, &[("query", &fill(query, &[]))], signal, window))
        .collect()
}

/// The same request over `window.baseline()`: only the `time` slots move; without them the
/// request is returned unchanged.
pub fn baseline(request: &Request, window: &Window) -> Request {
    let arguments = match &request.time {
        Some(time) => at_window(&request.arguments, time, &window.baseline()),
        None => request.arguments.clone(),
    };
    Request {
        arguments,
        ..request.clone()
    }
}

/// Widening, logs: list the stream field names over the window.
pub fn field_names_request(widening: &Widening, window: &Window) -> Request {
    request(&widening.field_names, &[], Signal::Activity, window)
}

/// Field names from a `stream_field_names` result whose name contains (case-insensitive) one of
/// the recipe's `field_keywords`, ordered by keyword order then result order; names must match
/// [A-Za-z0-9_.-]{1,128}; at most MAX_FIELDS. Unparsable input gives an empty list.
///
/// Namespace fields are ignored even when they contain "pod".
pub fn pick_fields(widening: &Widening, raw: &str) -> Vec<String> {
    let mut scored = Vec::new();
    for (index, name) in listing_values(raw).into_iter().enumerate() {
        if !valid_field_name(&name) {
            continue;
        }
        let lower = name.to_lowercase();
        if lower.contains("namespace") {
            continue;
        }
        if let Some(keyword) = widening
            .field_keywords
            .iter()
            .position(|keyword| lower.contains(keyword.as_str()))
        {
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
pub fn field_values_request(widening: &Widening, field: &str, window: &Window) -> Request {
    request(
        &widening.field_values,
        &[("field", field)],
        Signal::Activity,
        window,
    )
}

/// Selectors from the recipe's `selector` template for the values of a `stream_field_values`
/// result whose `similar(name, value)` is at least SIMILAR_MIN, best score first (ties: result
/// order), at most MAX_CANDIDATES. Values longer than 256 chars or holding a control character
/// are dropped; a value is escaped by the recipe. A field failing the pick_fields name rule gives none.
pub fn candidates(
    recipe: &Recipe,
    widening: &Widening,
    raw: &str,
    field: &str,
    name: &str,
) -> Vec<String> {
    if !valid_field_name(field) {
        return Vec::new();
    }
    let mut scored = Vec::new();
    for (index, value) in listing_values(raw).into_iter().enumerate() {
        if value.chars().count() > 256 || value.chars().any(char::is_control) {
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
        .map(|(_, _, value)| {
            fill(
                &widening.selector,
                &[("field", field), ("value", &recipe.value(&value))],
            )
        })
        .collect()
}

/// Widening probe: list all field names (not only stream fields) over the window.
pub fn plain_field_names_request(widening: &Widening, window: &Window) -> Request {
    request(&widening.plain_field_names, &[], Signal::Activity, window)
}

/// Plain field names containing one of the recipe's `plain_keywords`, in response order,
/// deduplicated and capped; names starting with `_` are internal and skipped.
pub fn pick_plain_fields(widening: &Widening, raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for value in listing_values(raw) {
        if !valid_field_name(&value) || value.starts_with('_') {
            continue;
        }
        let lower = value.to_lowercase();
        let interesting = widening
            .plain_keywords
            .iter()
            .any(|keyword| lower.contains(keyword.as_str()));
        if interesting && out.len() < MAX_PLAIN_FIELDS && !out.contains(&value) {
            out.push(value);
        }
    }
    out
}

/// A filter matching lines where any of `fields` contains `name`, case-insensitive; renamed
/// copies of a field across teams are matched by the same probe.
pub fn plain_selector(
    recipe: &Recipe,
    widening: &Widening,
    fields: &[String],
    name: &str,
) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    let name = recipe.name(name);
    let terms: Vec<String> = fields
        .iter()
        .filter(|field| valid_field_name(field.as_str()))
        .map(|field| {
            fill(
                &widening.plain_selector,
                &[("field", field), ("name", &name)],
            )
        })
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(format!("({})", terms.join(" OR ")))
    }
}

/// Last resort: match the message containing `name`, case-insensitive.
pub fn full_text_selector(recipe: &Recipe, widening: &Widening, name: &str) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    Some(fill(&widening.full_text, &[("name", &recipe.name(name))]))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipe::{Kind, builtins, step};
    use serde_json::json;
    use time::Duration;
    use time::macros::datetime;

    fn vm() -> &'static Recipe {
        &builtins()[0]
    }

    fn vl() -> &'static Recipe {
        &builtins()[1]
    }

    fn widening() -> &'static Widening {
        vl().widening.as_ref().unwrap()
    }

    fn time() -> Option<TimeFields> {
        Some(TimeFields {
            start: "/start".to_string(),
            end: "/end".to_string(),
        })
    }

    fn window() -> Window {
        let start = datetime!(2026-11-11 20:00:00 UTC);
        let end = datetime!(2026-11-12 12:00:00 UTC);
        Window { start, end }
    }

    #[test]
    fn recipe_is_read_from_tools() {
        let recipes = builtins();
        let kind = |tools: &[&str]| recipe_for(recipes, tools).map(|r| r.kind);
        assert_eq!(
            kind(&["query", "query_range", "series", "metrics", "labels"]),
            Some(Kind::Metrics)
        );
        assert_eq!(
            kind(&["query", "hits", "stream_field_values", "field_names"]),
            Some(Kind::Logs)
        );
        assert_eq!(kind(&["query_prometheus", "query_loki_logs"]), None);
    }

    #[test]
    fn step_bounds_points() {
        let w = window();
        assert_eq!(step(&w, 300), "192s");
        assert_eq!(step(&w, 48), "1200s");
        let ten = Window {
            start: w.start,
            end: w.start + Duration::seconds(10),
        };
        assert_eq!(step(&ten, 300), "1s");
    }

    #[test]
    fn metrics_requests_are_exact() {
        let w = window();
        let errors = metrics_requests(vm(), "kopia", None, Signal::Errors, &w);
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
                signal: Signal::Errors,
                time: time()
            }]
        );

        let jobs = metrics_requests(vm(), "kopia", None, Signal::Jobs, &w);
        assert_eq!(jobs.len(), 3);

        let dotted = metrics_requests(vm(), "a.b", None, Signal::Restarts, &w);
        let query = dotted[0].arguments["query"].as_str().unwrap();
        assert!(query.contains(r"a\.b"));
    }

    #[test]
    fn activity_uses_the_alias_when_known() {
        let w = window();
        let alias = metrics_requests(vm(), "kopia", Some("{job=\"kopia\"}"), Signal::Activity, &w);
        assert_eq!(alias[0].arguments["query"], json!("{job=\"kopia\"}"));
    }

    #[test]
    fn logs_requests_are_exact() {
        let w = window();
        let selector = r#"{kubernetes.container_name="kopia"}"#;

        let errors = logs_requests(vl(), selector, Signal::Errors, &w);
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
                signal: Signal::Errors,
                time: time()
            }]
        );

        let activity = logs_requests(vl(), selector, Signal::Activity, &w);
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
                signal: Signal::Activity,
                time: time()
            }]
        );

        assert!(logs_requests(vl(), selector, Signal::Saturation, &w).is_empty());
    }

    #[test]
    fn patterns_requests_are_exact() {
        let requests = patterns_requests(vl(), r#"{app="kopia"}"#, &window());
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].tool, "query");
        assert_eq!(requests[0].signal, Signal::Activity);
        assert_eq!(
            requests[0].arguments["query"],
            r#"{app="kopia"} | collapse_nums | stats by (_msg) count() basile_count, min(_time) _time, max(_time) basile_last | sort by (basile_count) | limit 200"#
        );
        assert_eq!(requests[0].arguments["start"], "2026-11-11T20:00:00Z");
        assert!(patterns_requests(vm(), "up", &window()).is_empty());
    }

    #[test]
    fn baseline_shifts_only_the_window() {
        let w = window();
        let request = metrics_requests(vm(), "kopia", None, Signal::Errors, &w)[0].clone();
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
            pick_fields(widening(), raw),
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
        assert_eq!(pick_fields(widening(), raw), vec!["unit".to_string()]);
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

        let out = candidates(vl(), widening(), &raw, "kubernetes.container_name", "kopia");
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

        assert!(
            candidates(
                vl(),
                widening(),
                "not json",
                "kubernetes.container_name",
                "kopia"
            )
            .is_empty()
        );
        assert!(candidates(vl(), widening(), &raw, "bad field", "kopia").is_empty());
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
        let requests = metrics_requests(vm(), "immich", None, Signal::Activity, &window());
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
            pick_plain_fields(widening(), raw),
            vec![
                "kubernetes.namespace_name".to_string(),
                "kubernetes.pod_name".to_string(),
                "k8s.pod".to_string(),
            ]
        );

        assert!(pick_plain_fields(widening(), "not json").is_empty());
    }

    #[test]
    fn plain_selector_is_exact() {
        let fields = vec!["kubernetes.namespace_name".to_string(), "pod".to_string()];

        assert_eq!(
            plain_selector(vl(), widening(), &fields, "immich"),
            Some(
                r#"("kubernetes.namespace_name":~"(?i)immich" OR "pod":~"(?i)immich")"#.to_string()
            )
        );

        assert_eq!(plain_selector(vl(), widening(), &[], "immich"), None);
        assert_eq!(plain_selector(vl(), widening(), &fields, ""), None);
    }

    #[test]
    fn hostile_names_stay_inside_the_string() {
        let name = r#"a" OR * OR "b\"#;

        assert_eq!(
            plain_selector(vl(), widening(), &["pod".to_string()], name),
            Some(r#"("pod":~"(?i)a\" OR * OR \"b\\")"#.to_string())
        );

        assert_eq!(
            full_text_selector(vl(), widening(), name),
            Some(r#"~"(?i)a\" OR * OR \"b\\""#.to_string())
        );

        assert_eq!(
            full_text_selector(vl(), widening(), "kopia.x"),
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

    #[test]
    fn sweep_requests_aggregate_without_a_name() {
        let logs = sweep_requests(vl(), Signal::Errors, &window());
        assert!(!logs.is_empty());
        for r in &logs {
            assert_eq!(r.tool, "stats_query_range");
            assert!(r.arguments["query"].as_str().unwrap().contains("| stats"));
        }
        let metrics = sweep_requests(vm(), Signal::Restarts, &window());
        assert!(!metrics.is_empty());
        for r in &metrics {
            assert_eq!(r.tool, "query_range");
            let query = r.arguments["query"].as_str().unwrap();
            assert!(
                !query.contains("{name}") && !query.contains("{{"),
                "{query}"
            );
        }
        let alerts = sweep_requests(vm(), Signal::Activity, &window());
        assert_eq!(alerts.len(), 1);
        let query = alerts[0].arguments["query"].as_str().unwrap();
        assert!(query.contains(r#"ALERTS{alertstate="firing""#), "{query}");
    }

    #[test]
    fn silent_request_is_one_point_just_before_the_window_end() {
        let reqs = silent_requests(vm(), &Signal::Activity, "kopia", None, &window());
        assert_eq!(reqs.len(), 1);
        let req = &reqs[0];
        assert_eq!(req.tool, "query_range");
        // The recipe's lag before the end: a point at "now" would come back empty.
        assert_eq!(req.arguments["start"], "2026-11-12T11:59:00Z");
        assert_eq!(req.arguments["end"], "2026-11-12T11:59:00Z");
        assert_eq!(req.arguments["step"], "1s");
        let query = req.arguments["query"].as_str().unwrap();
        // 2026-11-11T20:00:00Z, the window's start.
        assert!(
            query.contains(") < 1794427200, \"basile_last\", \"time\")"),
            "{query}"
        );
        assert!(
            query.contains("tlast_over_time({__name__=~\".*kopia.*\" or "),
            "{query}"
        );
        assert!(!query.contains("{selector}") && !query.contains("{since}"));

        let short = Window {
            start: window().end - Duration::seconds(10),
            end: window().end,
        };
        let req = &silent_requests(vm(), &Signal::Activity, "kopia", None, &short)[0];
        assert_eq!(req.arguments["end"], "2026-11-12T11:59:50Z");

        assert!(silent_requests(vl(), &Signal::Activity, "kopia", None, &window()).is_empty());
        assert!(silent_requests(vm(), &Signal::Errors, "kopia", None, &window()).is_empty());
    }

    #[test]
    fn silent_request_takes_only_a_plain_selector_alias() {
        let queries = |alias: &str| -> Vec<String> {
            silent_requests(vm(), &Signal::Activity, "kopia", Some(alias), &window())
                .iter()
                .map(|req| req.arguments["query"].as_str().unwrap().to_string())
                .collect()
        };
        let by_name = r#"tlast_over_time({__name__=~".*kopia.*" or "#;
        for plain in [
            "kopia_backup_run_success",
            r#"{__name__=~"kopia_.*"}"#,
            r#"up{job="a}b\"c", x='}'}"#,
        ] {
            // The name is asked first: an alias on one series would hide its stopped siblings.
            let queries = queries(plain);
            assert_eq!(queries.len(), 2, "{plain}");
            assert!(queries[0].contains(by_name), "{plain}");
            assert!(
                queries[1].contains(&format!("tlast_over_time({plain}[30d])")),
                "{plain}"
            );
        }
        // Query injection: each of these would end the rollup early or is not a selector.
        for hostile in [
            r#"x{a="b"}[1s]) or up or (y"#,
            "a or b",
            "last_over_time(x[1h])",
            r#"{a="b"} or {c="d"}"#,
            "{a=`b`}",
            r#"{a="b"#,
            "",
        ] {
            let queries = queries(hostile);
            assert_eq!(queries.len(), 1, "{hostile}");
            assert!(queries[0].contains(by_name), "{hostile}");
            assert!(
                hostile.is_empty() || !queries[0].contains(hostile),
                "{hostile}"
            );
        }
    }
}
