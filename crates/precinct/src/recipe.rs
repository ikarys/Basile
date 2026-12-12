//! Parses, validates, and renders Limier recipes for one MCP server.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use basile_domain::plan::{Signal, TimeFields, Window, regex_literal};
use basile_store::recipes::StoredRecipe;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use time::OffsetDateTime;

const PLACEHOLDERS: [&str; 10] = [
    "name", "query", "start", "end", "step", "limit", "field", "value", "selector", "since",
];
/// Admins paste recipes; a recipe is a few kilobytes.
const MAX_YAML_BYTES: usize = 65_536;
/// Points per window when a template does not set `points`.
const DEFAULT_POINTS: i64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Metrics,
    Logs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Escape {
    PromqlRegex,
    LogsqlString,
}

/// A query template for one MCP tool.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    pub tool: String,
    pub arguments: Map<String, Value>,
    #[serde(default)]
    pub points: Option<i64>,
    #[serde(default)]
    pub limit: Option<u64>,
}

/// Log widening strategy for a Logs recipe.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Widening {
    pub field_names: Template,
    pub field_values: Template,
    pub field_keywords: Vec<String>,
    pub selector: String,
    pub plain_field_names: Template,
    pub plain_keywords: Vec<String>,
    pub plain_selector: String,
    pub full_text: String,
}

/// Aggregated queries for a plan that names no system: each must aggregate on the server,
/// since a raw query over every series is cut at capture and loses most of them.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sweep {
    /// Defaults to the recipe's `request`.
    #[serde(default)]
    pub request: Option<Template>,
    pub signals: BTreeMap<String, Vec<String>>,
}

/// Metrics only: the series of an entity whose last sample is before the window. They are
/// absent from every window result, so only a query of their own can show them.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Silent {
    /// One plain series selector for `{name}`; an entity's alias that is one is asked as well.
    pub selector: String,
    /// Seconds before the window's end at which the query is evaluated, at most 3600: a store
    /// that hides its newest points answers nothing for a window ending now.
    #[serde(default)]
    pub lag: u32,
    /// Sent through `request`, evaluated once, `lag` before the window's end. `{selector}` is the selector
    /// above and `{since}` the window's start in epoch seconds. Each silent series comes as two
    /// rows told apart by the `basile_last` label: `time`, whose value is the epoch of the last
    /// sample, and `value`, the last sample. The lookback is the query's own.
    pub query: String,
}

/// A validated recipe document.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub id: String,
    pub kind: Kind,
    #[serde(rename = "match")]
    pub matches: Vec<String>,
    pub escape: Escape,
    pub request: Template,
    #[serde(default)]
    pub activity: Option<Template>,
    /// Logs only: every message pattern of a proven selector, counted server-side, for the
    /// `activity` signal. Rows name their count and last time as `PATTERN_COUNT` and
    /// `PATTERN_LAST` so the digest weighs each pattern by the lines it stands for.
    #[serde(default)]
    pub patterns: Option<Template>,
    #[serde(default)]
    pub signals: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub silent: Option<Silent>,
    #[serde(default)]
    pub sweep: Option<Sweep>,
    #[serde(default)]
    pub widening: Option<Widening>,
}

/// A rendered MCP tool call.
#[derive(Clone, Debug, PartialEq)]
pub struct Rendered {
    pub tool: String,
    pub arguments: Value,
    pub time: Option<TimeFields>,
}

impl Recipe {
    /// Parses a YAML recipe and validates it; the error is a sentence for an admin.
    pub fn parse(yaml: &str) -> Result<Recipe, String> {
        if yaml.len() > MAX_YAML_BYTES {
            return Err(format!("recipe longer than {MAX_YAML_BYTES} bytes"));
        }
        let recipe: Recipe = serde_saphyr::from_str(yaml).map_err(|e| e.to_string())?;
        recipe.validate()?;
        Ok(recipe)
    }

    /// Checks every invariant `parse` relies on, so a recipe is never half-applied.
    pub fn validate(&self) -> Result<(), String> {
        let id_ok = (1..=64).contains(&self.id.len())
            && self
                .id
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'));
        if !id_ok {
            return Err("id must be 1 to 64 characters of a-z, 0-9, _ and -".into());
        }
        if self.matches.is_empty() || self.matches.len() > 16 {
            return Err("match must list 1 to 16 tools".into());
        }
        for tool in &self.matches {
            check_tool(tool, "match")?;
        }
        check_request(&self.request, "request")?;
        if let Some(activity) = &self.activity {
            check_request(activity, "activity")?;
        }
        if let Some(patterns) = &self.patterns {
            check_request(patterns, "patterns")?;
        }
        check_signals(&self.signals, "signals")?;
        if let Some(silent) = &self.silent {
            if silent.lag > 3_600 {
                return Err("silent.lag is over 3600 seconds".into());
            }
            for (text, context) in [
                (&silent.selector, "silent.selector"),
                (&silent.query, "silent.query"),
            ] {
                if text.chars().count() > 2_000 {
                    return Err(format!("{context} is over 2000 characters"));
                }
                check_template(text).map_err(|e| format!("{e} in {context}"))?;
            }
        }
        if let Some(sweep) = &self.sweep {
            if let Some(request) = &sweep.request {
                check_request(request, "sweep.request")?;
            }
            check_signals(&sweep.signals, "sweep.signals")?;
        }
        if let Some(w) = &self.widening {
            check_request(&w.field_names, "widening.field_names")?;
            check_request(&w.field_values, "widening.field_values")?;
            check_request(&w.plain_field_names, "widening.plain_field_names")?;
            for (text, context) in [
                (&w.selector, "widening.selector"),
                (&w.plain_selector, "widening.plain_selector"),
                (&w.full_text, "widening.full_text"),
            ] {
                check_template(text).map_err(|e| format!("{e} in {context}"))?;
            }
            if w.field_keywords.len() > 16 || w.plain_keywords.len() > 16 {
                return Err("widening keyword lists hold at most 16 entries".into());
            }
        }
        Ok(())
    }

    /// True when the source exposes every tool the recipe matches on.
    pub fn matches(&self, tools: &[&str]) -> bool {
        self.matches
            .iter()
            .all(|tool| tools.contains(&tool.as_str()))
    }

    /// The query templates of `signal`; empty when the recipe has none for it.
    pub fn queries(&self, signal: Signal) -> &[String] {
        self.signals.get(signal.as_str()).map_or(&[], Vec::as_slice)
    }

    /// The entity name escaped for `{name}`: a regex literal, string-escaped for LogsQL.
    /// Entity names are already restricted by `plan::check` to letters, digits and `-_./:`.
    pub fn name(&self, name: &str) -> String {
        match self.escape {
            Escape::PromqlRegex => regex_literal(name),
            Escape::LogsqlString => escape_string(&regex_literal(name)),
        }
    }

    /// A source-supplied value escaped for `{value}` inside a double-quoted string.
    pub fn value(&self, value: &str) -> String {
        escape_string(value)
    }
}

/// `\` and `"` backslash-escaped, for a double-quoted string in a query language.
pub fn escape_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

impl Template {
    /// The tool call over `window`: `values` fill `{name}`, `{query}`, `{field}` and `{value}`;
    /// `{start}`, `{end}`, `{step}` and `{limit}` always come from the window and the template.
    pub fn render(&self, values: &[(&str, &str)], window: &Window) -> Rendered {
        let start = ts(window.start);
        let end = ts(window.end);
        let step = step(window, self.points.unwrap_or(DEFAULT_POINTS));
        let limit = self.limit.map(|n| n.to_string()).unwrap_or_default();
        let mut all = vec![
            ("start", start.as_str()),
            ("end", end.as_str()),
            ("step", step.as_str()),
            ("limit", limit.as_str()),
        ];
        all.extend(
            values
                .iter()
                .filter(|(k, _)| !matches!(*k, "start" | "end" | "step" | "limit")),
        );
        let arguments = Value::Object(self.arguments.clone());
        let time = match (self.key_of("{start}"), self.key_of("{end}")) {
            (Some(start), Some(end)) => Some(TimeFields {
                start: pointer(start),
                end: pointer(end),
            }),
            _ => None,
        };
        Rendered {
            tool: self.tool.clone(),
            arguments: render_value(&arguments, self.limit, &all),
            time,
        }
    }

    fn key_of(&self, placeholder: &str) -> Option<&str> {
        self.arguments
            .iter()
            .find(|(_, v)| v.as_str() == Some(placeholder))
            .map(|(k, _)| k.as_str())
    }
}

/// Step in whole seconds so the window holds at most `buckets` steps, formatted "<n>s".
pub fn step(window: &Window, buckets: i64) -> String {
    let secs = (window.end - window.start).whole_seconds();
    if secs <= 0 || buckets <= 0 {
        return "1s".to_string();
    }
    format!("{}s", (secs + buckets - 1) / buckets)
}

fn ts(dt: OffsetDateTime) -> String {
    basile_domain::rfc3339_secs(dt)
}

fn pointer(key: &str) -> String {
    format!("/{}", key.replace('~', "~0").replace('/', "~1"))
}

fn check_tool(tool: &str, context: &str) -> Result<(), String> {
    if tool.is_empty() || tool.chars().count() > 128 || tool.chars().any(char::is_whitespace) {
        return Err(format!(
            "a tool name in {context} is empty, too long or has spaces"
        ));
    }
    Ok(())
}

fn check_signals(signals: &BTreeMap<String, Vec<String>>, context: &str) -> Result<(), String> {
    for (key, queries) in signals {
        if !Signal::ALL.iter().any(|s| s.as_str() == key) {
            return Err(format!("unknown signal {key}"));
        }
        if queries.len() > 8 {
            return Err(format!("{context}.{key} has more than 8 queries"));
        }
        for query in queries {
            if query.chars().count() > 2_000 {
                return Err(format!(
                    "a query in {context}.{key} is over 2000 characters"
                ));
            }
            check_template(query).map_err(|e| format!("{e} in {context}.{key}"))?;
        }
    }
    Ok(())
}

fn check_request(template: &Template, context: &str) -> Result<(), String> {
    check_tool(&template.tool, context)?;
    check_value(&Value::Object(template.arguments.clone()), context)?;
    if template.points.is_some_and(|p| !(1..=10_000).contains(&p)) {
        return Err(format!("points in {context} must be 1 to 10000"));
    }
    if template.limit.is_some_and(|l| !(1..=10_000).contains(&l)) {
        return Err(format!("limit in {context} must be 1 to 10000"));
    }
    Ok(())
}

fn check_value(value: &Value, context: &str) -> Result<(), String> {
    match value {
        Value::String(text) => check_template(text).map_err(|e| format!("{e} in {context}")),
        Value::Array(items) => items.iter().try_for_each(|v| check_value(v, context)),
        Value::Object(items) => items
            .iter()
            .try_for_each(|(k, v)| check_value(v, &format!("{context}.{k}"))),
        _ => Ok(()),
    }
}

enum Part<'a> {
    Text(&'a str),
    Hole(&'a str),
}

/// `text` split into literal runs and `{placeholder}` names; `{{` and `}}` are literal braces.
fn parts(text: &str) -> Result<Vec<Part<'_>>, String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(['{', '}']) {
        out.push(Part::Text(&rest[..at]));
        let tail = &rest[at..];
        if tail.starts_with("{{") || tail.starts_with("}}") {
            out.push(Part::Text(&tail[..1]));
            rest = &tail[2..];
        } else if tail.starts_with('}') {
            return Err("unexpected } (write }} for a literal brace)".into());
        } else {
            let close = tail
                .find('}')
                .ok_or("unclosed { (write {{ for a literal brace)")?;
            out.push(Part::Hole(&tail[1..close]));
            rest = &tail[close + 1..];
        }
    }
    out.push(Part::Text(rest));
    Ok(out)
}

fn check_template(text: &str) -> Result<(), String> {
    for part in parts(text)? {
        if let Part::Hole(name) = part
            && !PLACEHOLDERS.contains(&name)
        {
            return Err(format!("unknown placeholder {{{name}}}"));
        }
    }
    Ok(())
}

/// `template` with each placeholder replaced by its value (absent: empty), in one pass so a
/// value is never expanded again. Expects a template that passed validation.
pub fn fill(template: &str, values: &[(&str, &str)]) -> String {
    parts(template)
        .unwrap_or_default()
        .into_iter()
        .map(|part| match part {
            Part::Text(text) => text,
            Part::Hole(name) => values
                .iter()
                .find(|(key, _)| *key == name)
                .map_or("", |(_, value)| *value),
        })
        .collect()
}

fn render_value(value: &Value, limit: Option<u64>, values: &[(&str, &str)]) -> Value {
    match value {
        Value::String(text) if text == "{limit}" && limit.is_some() => json!(limit),
        Value::String(text) => Value::String(fill(text, values)),
        Value::Array(items) => items
            .iter()
            .map(|v| render_value(v, limit, values))
            .collect(),
        Value::Object(items) => Value::Object(
            items
                .iter()
                .map(|(k, v)| (k.clone(), render_value(v, limit, values)))
                .collect(),
        ),
        _ => value.clone(),
    }
}

const BUILTIN: [&str; 2] = [
    include_str!("../recipes/victoriametrics.yaml"),
    include_str!("../recipes/victorialogs.yaml"),
];

static BUILTINS: LazyLock<Vec<Recipe>> = LazyLock::new(|| {
    BUILTIN
        .iter()
        .filter_map(|yaml| Recipe::parse(yaml).ok())
        .collect()
});

/// The recipes shipped with Basile, parsed once; a built-in that fails to parse is a bug caught by tests.
pub fn builtins() -> &'static [Recipe] {
    &BUILTINS
}

/// The embedded YAML of the built-in `id`, `None` for a custom id.
pub fn builtin_yaml(id: &str) -> Option<&'static str> {
    BUILTIN
        .iter()
        .zip(builtins())
        .find(|(_, recipe)| recipe.id == id)
        .map(|(yaml, _)| *yaml)
}

/// The recipes a run uses: each built-in unless a stored row overrides it, then the custom
/// rows; disabled ones dropped, ordered by id so the first match is stable. A stored recipe
/// that no longer parses (the loader got stricter since it was saved) is skipped, not fatal.
pub fn active(rows: &[StoredRecipe]) -> Vec<Recipe> {
    let mut recipes: Vec<Recipe> = builtins()
        .iter()
        .filter(|builtin| !rows.iter().any(|row| row.id == builtin.id))
        .cloned()
        .collect();
    for row in rows.iter().filter(|row| row.enabled) {
        let parsed = match &row.yaml {
            Some(yaml) => Recipe::parse(yaml),
            None => builtins()
                .iter()
                .find(|builtin| builtin.id == row.id)
                .cloned()
                .ok_or_else(|| "no yaml and no built-in".to_owned()),
        };
        match parsed {
            Ok(recipe) if recipe.id == row.id => recipes.push(recipe),
            Ok(_) => tracing::warn!(recipe = %row.id, "stored recipe id mismatch, skipped"),
            Err(error) => tracing::warn!(recipe = %row.id, %error, "stored recipe skipped"),
        }
    }
    recipes.sort_by(|a, b| a.id.cmp(&b.id));
    recipes
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn builtins_parse() {
        assert_eq!(builtins().len(), 2);

        for yaml in BUILTIN {
            let parsed = Recipe::parse(yaml);
            assert!(
                parsed.is_ok(),
                "built-in recipe failed to parse: {parsed:?}"
            );
        }
    }

    fn row(id: &str, yaml: Option<&str>, enabled: bool) -> StoredRecipe {
        StoredRecipe {
            id: id.to_owned(),
            yaml: yaml.map(str::to_owned),
            enabled,
        }
    }

    #[test]
    fn active_overlays_stored_rows_on_builtins() {
        let ids = |recipes: Vec<Recipe>| recipes.into_iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(ids(active(&[])), ["victorialogs", "victoriametrics"]);

        let custom = builtin_yaml("victoriametrics")
            .expect("built-in")
            .replace("id: victoriametrics", "id: custom");
        let edited = builtin_yaml("victorialogs")
            .expect("built-in")
            .replace("match: [query, hits,", "match: [query, other_hits,");
        let rows = [
            row("victoriametrics", None, false),
            row("victorialogs", Some(&edited), true),
            row("custom", Some(&custom), true),
            row("broken", Some("id: broken"), true),
            row("off", Some(&custom.replace("id: custom", "id: off")), false),
        ];
        let recipes = active(&rows);
        assert_eq!(ids(recipes.clone()), ["custom", "victorialogs"]);
        assert!(recipes[1].matches.iter().any(|tool| tool == "other_hits"));

        let mismatch = [row("other", Some(&custom), true)];
        assert_eq!(active(&mismatch).len(), 2);
    }

    #[test]
    fn fill_replaces_placeholders_once() {
        assert_eq!(fill("{{a}} {name}", &[("name", "x")]), "{a} x");
        assert_eq!(fill("{name}", &[("name", "{query}")]), "{query}");
    }

    #[test]
    fn parse_refuses_bad_templates_and_fields() {
        let unknown_placeholder = r#"
id: test
kind: metrics
match: [tool]
escape: promql_regex
request:
  tool: q
  arguments: {}
signals:
  errors:
    - "{foo}"
"#;
        let err = Recipe::parse(unknown_placeholder).unwrap_err();
        assert!(err.contains("foo"));

        let unclosed = r#"
id: test
kind: metrics
match: [tool]
escape: promql_regex
request:
  tool: q
  arguments: {}
signals:
  errors:
    - "query {"
"#;
        let err = Recipe::parse(unclosed).unwrap_err();
        assert!(err.contains("unclosed"));

        let unknown_top_level = r#"
id: test
kind: metrics
match: [tool]
escape: promql_regex
request:
  tool: q
  arguments: {}
extra: true
"#;
        let err = Recipe::parse(unknown_top_level).unwrap_err();
        assert!(err.contains("extra"));

        let unknown_signal = r#"
id: test
kind: metrics
match: [tool]
escape: promql_regex
request:
  tool: q
  arguments: {}
signals:
  latency:
    - "up"
"#;
        let err = Recipe::parse(unknown_signal).unwrap_err();
        assert!(err.contains("latency"));

        let bad_id = r#"
id: Bad Id
kind: metrics
match: [tool]
escape: promql_regex
request:
  tool: q
  arguments: {}
"#;
        let err = Recipe::parse(bad_id).unwrap_err();
        assert!(err.contains("id"));
    }

    #[test]
    fn render_fills_window_values_and_time_pointers() {
        let start = datetime!(2026-01-01 00:00:00 UTC);
        let end = datetime!(2026-01-01 01:00:00 UTC);
        let window = Window { start, end };

        let template = Template {
            tool: "q".into(),
            arguments: json!({
                "query": "{query}",
                "start": "{start}",
                "end": "{end}",
                "limit": "{limit}"
            })
            .as_object()
            .unwrap()
            .clone(),
            points: None,
            limit: Some(1000),
        };

        let rendered = template.render(&[("query", "up")], &window);

        assert_eq!(
            rendered.arguments,
            json!({
                "query": "up",
                "start": "2026-01-01T00:00:00Z",
                "end": "2026-01-01T01:00:00Z",
                "limit": 1000
            })
        );

        assert_eq!(
            rendered.time,
            Some(TimeFields {
                start: "/start".into(),
                end: "/end".into()
            })
        );
    }

    #[test]
    fn step_uses_whole_seconds() {
        let start = datetime!(2026-01-01 00:00:00 UTC);
        let end = start + time::Duration::seconds(3600);
        let window = Window { start, end };

        assert_eq!(step(&window, 300), "12s");

        let zero = Window { start, end: start };
        assert_eq!(step(&zero, 300), "1s");
    }

    #[test]
    fn escaping_matches_query_language() {
        let recipe = Recipe {
            id: "test".into(),
            kind: Kind::Metrics,
            matches: vec!["tool".into()],
            escape: Escape::LogsqlString,
            request: Template {
                tool: "q".into(),
                arguments: Map::new(),
                points: None,
                limit: None,
            },
            activity: None,
            patterns: None,
            signals: BTreeMap::new(),
            silent: None,
            sweep: None,
            widening: None,
        };

        assert_eq!(recipe.value("a\"b"), "a\\\"b");
        assert_eq!(recipe.name("a.b"), "a\\\\.b");
    }

    #[test]
    fn sweep_signals_are_validated() {
        let base = "id: s\nkind: metrics\nmatch: [query_range]\nescape: promql_regex\n\
                    request: { tool: query_range, arguments: { query: \"{query}\" } }\n";
        let err =
            Recipe::parse(&format!("{base}sweep: {{ signals: {{ bogus: [up] }} }}\n")).unwrap_err();
        assert!(err.contains("unknown signal bogus"), "{err}");
        let err = Recipe::parse(&format!(
            "{base}sweep: {{ request: {{ tool: \"\", arguments: {{}} }}, signals: {{}} }}\n"
        ))
        .unwrap_err();
        assert!(err.contains("sweep.request"), "{err}");
    }

    #[test]
    fn silent_section_is_validated() {
        let yaml = builtin_yaml("victoriametrics").expect("built-in");
        assert!(Recipe::parse(yaml).unwrap().silent.is_some());

        let bad_hole = yaml.replace("< {since}, \"basile_last\", \"time\")", "< {nope})");
        assert_eq!(
            Recipe::parse(&bad_hole).unwrap_err(),
            "unknown placeholder {nope} in silent.query"
        );
        let unknown_key = yaml.replace("silent:\n", "silent:\n  lookback: 30d\n");
        assert!(Recipe::parse(&unknown_key).is_err());
    }
}
