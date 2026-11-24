//! The model's reading of a question: entities, window, signals, sources. Checked here before any query is built from it (no IO).

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::memory::EntityKind;

/// Maximum entities in a plan.
pub const PLAN_MAX_ENTITIES: usize = 5;
/// Maximum explicit signals in a plan before `Activity` is appended.
pub const PLAN_MAX_SIGNALS: usize = 5;
/// Maximum entity name length in characters.
pub const NAME_MAX_CHARS: usize = 64;
/// Maximum window span in days.
pub const WINDOW_MAX_DAYS: i64 = 7;
/// How far back a window may end, in days.
pub const WINDOW_LOOKBACK_DAYS: i64 = 90;
/// Maximum unknown items kept for display.
pub const UNKNOWN_MAX: usize = 10;
/// Maximum unknown item length in characters after sanitising.
pub const UNKNOWN_MAX_CHARS: usize = 200;
/// Maximum generic tool calls in a plan.
pub const MAX_CALLS: usize = 8;
/// Maximum serialized length of one call's arguments.
pub const ARGUMENTS_MAX_CHARS: usize = 4000;

const SOURCE_MAX: usize = 8;
/// Depth beyond which hostile nesting is refused.
const FITS_MAX_DEPTH: usize = 8;

/// What the question asks about an entity; code turns each one into source requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    Errors,
    Restarts,
    Jobs,
    Saturation,
    Availability,
    Activity,
}

impl Signal {
    /// Every signal, in the order shown to the model.
    pub const ALL: [Self; 6] = [
        Self::Errors,
        Self::Restarts,
        Self::Jobs,
        Self::Saturation,
        Self::Availability,
        Self::Activity,
    ];

    /// The snake_case token the model uses for this signal.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Errors => "errors",
            Self::Restarts => "restarts",
            Self::Jobs => "jobs",
            Self::Saturation => "saturation",
            Self::Availability => "availability",
            Self::Activity => "activity",
        }
    }
}

/// A read tool the model may call, with its MCP input schema.
pub struct ToolSchema<'a> {
    pub source: &'a str,
    pub tool: &'a str,
    pub schema: &'a Value,
}

/// One checked tool call of the generic path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    pub source: String,
    pub tool: String,
    /// Always a JSON object; `check` has validated it against the tool schema.
    pub arguments: Value,
    /// Entity name the call is about.
    pub subject: String,
    pub signal: Signal,
    /// `None` for a tool without a time range (a pod list, active alerts): no baseline then.
    #[serde(default)]
    pub time: Option<TimeFields>,
    /// A listing call (labels, streams, field or metric names) run before the queries; its
    /// results feed the refine call.
    #[serde(default)]
    pub explore: bool,
    /// The part of `arguments` that designates `subject`, which code may store as a learned
    /// alias once the call returned data. Model output: checked again before storage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
}

/// JSON pointers (RFC 6901) into `arguments` of the values that hold the window start and end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeFields {
    pub start: String,
    pub end: String,
}

/// One entity of the plan, name as the map spells it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanEntity {
    /// Entity name after trimming and character checks.
    pub name: String,
    /// Entity kind parsed from the model's token.
    pub kind: EntityKind,
}

/// The period the question is about, UTC, `start < end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    /// Window start instant.
    pub start: DateTime<Utc>,
    /// Window end instant.
    pub end: DateTime<Utc>,
}

impl Window {
    /// The period of the same length that ends where this one starts.
    #[must_use]
    pub fn baseline(&self) -> Self {
        let length = self.end - self.start;
        Self {
            start: self.start - length,
            end: self.start,
        }
    }
}

/// A checked plan: every field is safe to interpolate into a query template.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// Entities to query, deduplicated.
    pub entities: Vec<PlanEntity>,
    /// Checked time window.
    pub window: Window,
    /// Deduplicated; always ends with `Activity`.
    pub signals: Vec<Signal>,
    /// Source ids, a subset of the sources enabled for the turn, deduplicated, in the order given.
    pub sources: Vec<String>,
    /// What the model could not place; shown to the user, never queried.
    pub unknown: Vec<String>,
    /// Generic-path calls, checked against the turn's read tools; empty for adapter-only plans.
    #[serde(default)]
    pub calls: Vec<ToolCall>,
}

/// Why a plan was refused; `message` is a sentence the model can act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanRefusal {
    NotAnObject,
    Entities,
    EntityName,
    EntityKind,
    Window,
    WindowTooLong,
    WindowOutOfRange,
    Signals,
    Sources,
    Calls,
    CallTool,
    CallArguments,
    CallTime,
}

impl PlanRefusal {
    /// A sentence the model can act on.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::NotAnObject => {
                "The plan must be one JSON object with entities, window, signals, sources and unknown."
            }
            Self::Entities => {
                "Give 0 to 5 entities, each an object with a name and a kind; [] when the question names no system."
            }
            Self::EntityName => {
                "An entity name is 1 to 64 characters of letters, digits, - _ . / and :, as the map spells it."
            }
            Self::EntityKind => {
                "Unknown entity kind: use service, namespace, app, team, host, database, cluster, job, index, alert_rule or other."
            }
            Self::Window => {
                "window.start and window.end must be RFC 3339 timestamps with start before end."
            }
            Self::WindowTooLong => {
                "The window must span at most 7 days: narrow it to the period the question names."
            }
            Self::WindowOutOfRange => {
                "The window must end within the last 90 days and start before the time the question was asked."
            }
            Self::Signals => {
                "signals: 1 to 5 of errors, restarts, jobs, saturation, availability, activity."
            }
            Self::Sources => {
                "sources: 1 to 8 ids among the sources enabled for this turn, listed in the question."
            }
            Self::Calls => {
                "calls: at most 8 objects with source, tool, arguments, subject, signal and an optional time."
            }
            Self::CallTool => {
                "A call names a tool that is not among the read tools listed for its source."
            }
            Self::CallArguments => {
                "A call's arguments do not match the tool's input schema (unknown key, missing required key, wrong type or value), or exceed 4000 characters."
            }
            Self::CallTime => {
                "When present, time.start and time.end must be two different JSON pointers into arguments (for example /start, not /arguments/start); code writes the window there."
            }
        }
    }
}

/// Parse and check the model's plan text. `now` bounds the window; `sources` are the source ids
/// enabled for this turn; `tools` are the read tools available for the generic path. Unknown JSON
/// fields are ignored; `unknown` and `calls` may be absent.
pub fn check(
    text: &str,
    now: DateTime<Utc>,
    sources: &[String],
    tools: &[ToolSchema<'_>],
) -> Result<Plan, PlanRefusal> {
    let value = serde_json::from_str::<Value>(text).map_err(|_| PlanRefusal::NotAnObject)?;
    let Value::Object(_) = value else {
        return Err(PlanRefusal::NotAnObject);
    };

    let entities = entities_of(value.get("entities"))?;
    let window = window_of(value.get("window"), now)?;
    let signals = signals_of(value.get("signals"))?;
    let sources = sources_of(value.get("sources"), sources)?;
    let unknown = unknown_of(value.get("unknown"));
    let calls = calls_of(value.get("calls"), tools, &window)?;

    Ok(Plan {
        entities,
        window,
        signals,
        sources,
        unknown,
        calls,
    })
}

/// Parse a refine answer: the queries to run after the explore calls listed.
pub fn check_refined(
    text: &str,
    plan: &Plan,
    tools: &[ToolSchema<'_>],
) -> Result<Vec<ToolCall>, PlanRefusal> {
    let value = serde_json::from_str::<Value>(text).map_err(|_| PlanRefusal::NotAnObject)?;
    let Value::Object(_) = value else {
        return Err(PlanRefusal::NotAnObject);
    };

    let mut calls = calls_of(value.get("calls"), tools, &plan.window)?;
    calls.retain(|call| plan.sources.iter().any(|source| source == &call.source));
    for call in &mut calls {
        call.explore = false;
    }

    Ok(calls)
}

/// JSON Schema of a plan, for the planner prompt and the `limier_fetch` tool. `window` and
/// `sources` are optional there (the run's are used); the planner is told to always give them.
#[must_use]
pub fn schema() -> Value {
    let kinds = [
        "service",
        "namespace",
        "app",
        "team",
        "host",
        "database",
        "cluster",
        "job",
        "index",
        "alert_rule",
        "other",
    ];
    let signals: Vec<&str> = Signal::ALL.iter().map(|s| s.as_str()).collect();

    json!({
        "type": "object",
        "properties": {
            "entities": {
                "type": "array",
                "maxItems": PLAN_MAX_ENTITIES,
                "items": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string" },
                        "kind": { "type": "string", "enum": kinds.to_vec() }
                    },
                    "required": ["name", "kind"]
                }
            },
            "window": {
                "type": "object",
                "properties": {
                    "start": { "type": "string", "format": "date-time" },
                    "end": { "type": "string", "format": "date-time" }
                },
                "required": ["start", "end"]
            },
            "signals": {
                "type": "array",
                "maxItems": PLAN_MAX_SIGNALS,
                "items": { "type": "string", "enum": signals }
            },
            "sources": {
                "type": "array",
                "maxItems": SOURCE_MAX,
                "items": { "type": "string" }
            },
            "unknown": {
                "type": "array",
                "items": { "type": "string" }
            },
            "calls": {
                "type": "array",
                "maxItems": MAX_CALLS,
                "description": "Only for sources without an adapter: concrete calls of their listed read tools. time holds JSON pointers to the arguments carrying the window start and end, and code fills them; omit it when the tool takes no time range. Mark explore: true on a listing call (labels, label values, streams, field or metric names) for a source where the map gives no selector for the entity; code runs those first and asks you for the queries. Give selector: the part of a query's arguments that designates the subject.",
                "items": {
                    "type": "object",
                    "properties": {
                        "source": { "type": "string" },
                        "tool": { "type": "string" },
                        "arguments": { "type": "object" },
                        "subject": { "type": "string" },
                        "signal": { "type": "string", "enum": signals },
                        "time": {
                            "type": "object",
                            "properties": {
                                "start": { "type": "string" },
                                "end": { "type": "string" }
                            },
                            "required": ["start", "end"]
                        },
                        "explore": { "type": "boolean" },
                        "selector": { "type": "string" }
                    },
                    "required": ["source", "tool", "arguments", "subject", "signal"]
                }
            }
        },
        "required": ["entities", "signals"]
    })
}

/// Escape `name` for use inside a regex matcher such as `pod=~"<name>.*"`: only `.` can appear
/// among the characters `check` lets through, and it must match literally.
#[must_use]
pub fn regex_literal(name: &str) -> String {
    name.replace('.', "\\.")
}

/// Rewrite the checked time-pointer slots in a call's arguments with `window` bounds.
/// The pointers must already have been checked to exist; this only rewrites the cloned arguments.
/// The caller uses it with `window.baseline()` to build the baseline call.
#[must_use]
pub fn at_window(arguments: &Value, time: &TimeFields, window: &Window) -> Value {
    let mut out = arguments.clone();
    if let Some(slot) = out.pointer_mut(&time.start) {
        *slot = window_bound(slot, window.start);
    }
    if let Some(slot) = out.pointer_mut(&time.end) {
        *slot = window_bound(slot, window.end);
    }
    out
}

fn window_bound(original: &Value, instant: DateTime<Utc>) -> Value {
    if original.is_number() {
        // Epoch milliseconds are recognizable by magnitude; smaller numbers are seconds.
        let millis = original
            .as_f64()
            .is_some_and(|n| n.abs() >= 100_000_000_000.0);
        if millis {
            Value::from(instant.timestamp_millis())
        } else {
            Value::from(instant.timestamp())
        }
    } else {
        Value::String(instant.to_rfc3339_opts(SecondsFormat::Secs, true))
    }
}

fn calls_of(
    v: Option<&Value>,
    tools: &[ToolSchema<'_>],
    window: &Window,
) -> Result<Vec<ToolCall>, PlanRefusal> {
    if v.is_none() || matches!(v, Some(Value::Null)) {
        return Ok(Vec::new());
    }

    let Some(items) = v.and_then(Value::as_array) else {
        return Err(PlanRefusal::Calls);
    };
    if items.len() > MAX_CALLS {
        return Err(PlanRefusal::Calls);
    }

    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Value::Object(fields) = item else {
            return Err(PlanRefusal::Calls);
        };

        let Some(source) = fields.get("source").and_then(Value::as_str) else {
            return Err(PlanRefusal::CallTool);
        };
        let Some(tool) = fields.get("tool").and_then(Value::as_str) else {
            return Err(PlanRefusal::CallTool);
        };
        // The prompt lists tools as source/tool, so models may copy that form.
        let tool = tool
            .strip_prefix(source)
            .and_then(|t| t.strip_prefix('/'))
            .unwrap_or(tool);
        let Some(schema) = tools.iter().find(|t| t.source == source && t.tool == tool) else {
            return Err(PlanRefusal::CallTool);
        };

        let Some(subject) = fields.get("subject").and_then(Value::as_str) else {
            return Err(PlanRefusal::Calls);
        };
        let subject = subject.trim();
        if !plain(subject, 1, NAME_MAX_CHARS) {
            return Err(PlanRefusal::Calls);
        }

        let Some(signal_token) = fields.get("signal").and_then(Value::as_str) else {
            return Err(PlanRefusal::Calls);
        };
        let Some(signal) =
            serde_json::from_value::<Signal>(Value::String(signal_token.to_owned())).ok()
        else {
            return Err(PlanRefusal::Calls);
        };

        let Some(arguments) = fields.get("arguments") else {
            return Err(PlanRefusal::CallArguments);
        };
        if !arguments.is_object() {
            return Err(PlanRefusal::CallArguments);
        }
        if arguments.to_string().chars().count() > ARGUMENTS_MAX_CHARS {
            return Err(PlanRefusal::CallArguments);
        }
        if !fits(arguments, schema.schema, 0) {
            return Err(PlanRefusal::CallArguments);
        }

        let time = match fields.get("time") {
            None | Some(Value::Null) => None,
            Some(time) => Some(time_fields(time, arguments)?),
        };
        let arguments = match &time {
            Some(time) => at_window(arguments, time, window),
            None => arguments.clone(),
        };

        let explore = match fields.get("explore") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(explore)) => *explore,
            Some(_) => return Err(PlanRefusal::Calls),
        };
        let selector = match fields.get("selector") {
            None | Some(Value::Null) => None,
            Some(Value::String(selector)) => {
                let selector = selector.trim();
                if selector.is_empty()
                    || selector.chars().count() > 256
                    || selector.chars().any(char::is_control)
                {
                    None
                } else {
                    Some(selector.to_owned())
                }
            }
            Some(_) => return Err(PlanRefusal::Calls),
        };

        out.push(ToolCall {
            source: source.to_owned(),
            tool: tool.to_owned(),
            arguments,
            subject: subject.to_owned(),
            signal,
            time,
            explore,
            selector,
        });
    }

    Ok(out)
}

fn time_fields(time: &Value, arguments: &Value) -> Result<TimeFields, PlanRefusal> {
    let resolves = |p: &str| arguments.pointer(p).map(|_| p.to_owned());
    let pointer = |key| {
        let p = time
            .get(key)
            .and_then(Value::as_str)
            .filter(|p| p.starts_with('/'))
            .ok_or(PlanRefusal::CallTime)?;
        // Models write pointers from the call object, so /arguments/... is a common slip.
        resolves(p)
            .or_else(|| {
                p.strip_prefix("/arguments")
                    .filter(|r| r.starts_with('/'))
                    .and_then(resolves)
            })
            .ok_or(PlanRefusal::CallTime)
    };
    let (start, end) = (pointer("start")?, pointer("end")?);
    if start == end {
        return Err(PlanRefusal::CallTime);
    }
    Ok(TimeFields { start, end })
}

fn fits(value: &Value, schema: &Value, depth: usize) -> bool {
    if depth > FITS_MAX_DEPTH {
        return false;
    }

    let Some(fields) = schema.as_object() else {
        return true;
    };
    if fields.is_empty() {
        return true;
    }

    if let Some(t) = fields.get("type")
        && !type_ok(value, t)
    {
        return false;
    }

    if let Some(items) = fields.get("enum")
        && !items.as_array().is_some_and(|items| items.contains(value))
    {
        return false;
    }

    if let Some(obj) = value.as_object() {
        if let Some(required) = fields.get("required").and_then(Value::as_array)
            && !required
                .iter()
                .all(|r| r.as_str().is_some_and(|key| obj.contains_key(key)))
        {
            return false;
        }

        let props = fields.get("properties").and_then(Value::as_object);
        let closed = depth == 0
            || fields
                .get("additionalProperties")
                .is_some_and(|v| *v == Value::Bool(false));
        // At top level a schema without `properties` says nothing about keys; below it,
        // `additionalProperties: false` without `properties` allows none.
        if closed {
            let known = |key: &String| props.is_some_and(|props| props.contains_key(key));
            if (props.is_some() || depth > 0) && !obj.keys().all(known) {
                return false;
            }
        }

        if let Some(props) = props
            && !props
                .iter()
                .all(|(key, sub)| obj.get(key).is_none_or(|v| fits(v, sub, depth + 1)))
        {
            return false;
        }
    }

    if let (Some(items), Some(items_schema)) = (value.as_array(), fields.get("items"))
        && !items.iter().all(|item| fits(item, items_schema, depth + 1))
    {
        return false;
    }

    // format, pattern, anyOf and friends are left to the tool: this guard only rejects what the
    // caller can cheaply prove wrong before the read-only tool sees the arguments.
    true
}

fn type_ok(value: &Value, t: &Value) -> bool {
    match t {
        Value::String(token) => type_token_ok(value, token),
        Value::Array(tokens) => tokens
            .iter()
            .any(|token| token.as_str().is_some_and(|s| type_token_ok(value, s))),
        _ => true,
    }
}

fn type_token_ok(value: &Value, token: &str) -> bool {
    match token {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => false,
    }
}

fn entities_of(v: Option<&Value>) -> Result<Vec<PlanEntity>, PlanRefusal> {
    let Some(Value::Array(items)) = v else {
        return Err(PlanRefusal::Entities);
    };
    if items.len() > PLAN_MAX_ENTITIES {
        return Err(PlanRefusal::Entities);
    }

    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Value::Object(fields) = item else {
            return Err(PlanRefusal::Entities);
        };
        let Some(name) = fields.get("name").and_then(Value::as_str) else {
            return Err(PlanRefusal::Entities);
        };
        let Some(kind) = fields.get("kind").and_then(Value::as_str) else {
            return Err(PlanRefusal::Entities);
        };

        let name = name.trim();
        if crate::memory::check_name(name).is_err() {
            return Err(PlanRefusal::EntityName);
        }
        let Some(kind) = EntityKind::parse(kind) else {
            return Err(PlanRefusal::EntityKind);
        };

        let entity = PlanEntity {
            name: name.to_owned(),
            kind,
        };
        if !out.contains(&entity) {
            out.push(entity);
        }
    }

    Ok(out)
}

fn window_of(v: Option<&Value>, now: DateTime<Utc>) -> Result<Window, PlanRefusal> {
    let Some(Value::Object(fields)) = v else {
        return Err(PlanRefusal::Window);
    };
    let Some(start) = timestamp(fields.get("start")) else {
        return Err(PlanRefusal::Window);
    };
    let Some(end) = timestamp(fields.get("end")) else {
        return Err(PlanRefusal::Window);
    };

    if start >= end {
        return Err(PlanRefusal::Window);
    }
    if end - start > TimeDelta::days(WINDOW_MAX_DAYS) {
        return Err(PlanRefusal::WindowTooLong);
    }

    let Some(min_end) = now.checked_sub_signed(TimeDelta::days(WINDOW_LOOKBACK_DAYS)) else {
        return Err(PlanRefusal::WindowOutOfRange);
    };
    let end = if end > now { now } else { end };
    if end < min_end || start >= end {
        return Err(PlanRefusal::WindowOutOfRange);
    }

    Ok(Window { start, end })
}

fn signals_of(v: Option<&Value>) -> Result<Vec<Signal>, PlanRefusal> {
    let Some(items) = v.and_then(strings_of) else {
        return Err(PlanRefusal::Signals);
    };
    if items.is_empty() || items.len() > PLAN_MAX_SIGNALS {
        return Err(PlanRefusal::Signals);
    }

    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(signal) = serde_json::from_value::<Signal>(Value::String(item)).ok() else {
            return Err(PlanRefusal::Signals);
        };
        if !out.contains(&signal) {
            out.push(signal);
        }
    }

    if !out.contains(&Signal::Activity) {
        out.push(Signal::Activity);
    }

    Ok(out)
}

fn sources_of(v: Option<&Value>, allowed: &[String]) -> Result<Vec<String>, PlanRefusal> {
    let Some(items) = v.and_then(strings_of) else {
        return Err(PlanRefusal::Sources);
    };
    if items.is_empty() || items.len() > SOURCE_MAX {
        return Err(PlanRefusal::Sources);
    }

    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if !allowed.contains(&item) {
            return Err(PlanRefusal::Sources);
        }
        if !out.contains(&item) {
            out.push(item);
        }
    }

    Ok(out)
}

fn unknown_of(v: Option<&Value>) -> Vec<String> {
    let Some(items) = v.and_then(strings_of) else {
        return Vec::new();
    };

    items
        .into_iter()
        .take(UNKNOWN_MAX)
        .map(|item| {
            item.chars()
                .filter(|c| !c.is_control())
                .take(UNKNOWN_MAX_CHARS)
                .collect()
        })
        .collect()
}

fn timestamp(v: Option<&Value>) -> Option<DateTime<Utc>> {
    v.and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
}

fn strings_of(v: &Value) -> Option<Vec<String>> {
    let Value::Array(items) = v else {
        return None;
    };
    items
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn plain(s: &str, min: usize, max: usize) -> bool {
    let len = s.chars().count();
    (min..=max).contains(&len)
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 13, 12, 0, 0).unwrap()
    }

    fn sources() -> Vec<String> {
        ["victoriametrics", "victorialogs"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    fn es_sources() -> Vec<String> {
        vec!["es".to_string()]
    }

    fn es_search_schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "index": { "type": "string" },
                "query_body": { "type": "object" }
            },
            "required": ["index", "query_body"]
        })
    }

    fn es_search_tools(schema: &Value) -> [ToolSchema<'_>; 1] {
        [ToolSchema {
            source: "es",
            tool: "search",
            schema,
        }]
    }

    fn valid() -> Value {
        json!({
            "entities": [{"name": "kopia", "kind": "service"}],
            "window": {"start": "2026-11-12T20:00:00Z", "end": "2026-11-13T06:00:00Z"},
            "signals": ["errors", "jobs"],
            "sources": ["victoriametrics", "victorialogs"],
            "unknown": []
        })
    }

    fn check_with(v: Value) -> Result<Plan, PlanRefusal> {
        check(&v.to_string(), now(), &sources(), &[])
    }

    fn es_call(extra: Value) -> Value {
        let mut call = json!({
            "source": "es",
            "tool": "search",
            "arguments": {"index": "logs-*", "query_body": {}},
            "subject": "kopia",
            "signal": "errors"
        });
        for (key, value) in extra.as_object().unwrap() {
            call[key] = value.clone();
        }
        call
    }

    #[test]
    fn explore_and_selector_parse() {
        let schema = es_search_schema();
        let tools = es_search_tools(&schema);
        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!([es_call(json!({"explore": true, "selector": " app:kopia "}))]);

        let plan = check(&v.to_string(), now(), &es_sources(), &tools).unwrap();
        assert!(plan.calls[0].explore);
        assert_eq!(plan.calls[0].selector.as_deref(), Some("app:kopia"));
    }

    #[test]
    fn non_bool_explore_is_refused() {
        let schema = es_search_schema();
        let tools = es_search_tools(&schema);
        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!([es_call(json!({"explore": "yes"}))]);

        assert_eq!(
            check(&v.to_string(), now(), &es_sources(), &tools),
            Err(PlanRefusal::Calls)
        );
    }

    #[test]
    fn a_selector_with_a_control_char_is_dropped() {
        let schema = es_search_schema();
        let tools = es_search_tools(&schema);
        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!([es_call(json!({"selector": "app:\u{1b}kopia"}))]);

        let plan = check(&v.to_string(), now(), &es_sources(), &tools).unwrap();
        assert_eq!(plan.calls[0].selector, None);
    }

    #[test]
    fn check_refined_drops_explore_and_sources_outside_the_plan() {
        let schema = es_search_schema();
        let tools = [
            ToolSchema {
                source: "es",
                tool: "search",
                schema: &schema,
            },
            ToolSchema {
                source: "other",
                tool: "search",
                schema: &schema,
            },
        ];
        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!([es_call(json!({"explore": true}))]);
        let plan = check(&v.to_string(), now(), &es_sources(), &tools).unwrap();

        let mut foreign = es_call(json!({}));
        foreign["source"] = json!("other");
        let refined =
            json!({"calls": [es_call(json!({"explore": true, "selector": "app:kopia"})), foreign]});

        let calls = check_refined(&refined.to_string(), &plan, &tools).unwrap();
        assert_eq!(calls.len(), 1);
        assert!(!calls[0].explore);
        assert_eq!(calls[0].selector.as_deref(), Some("app:kopia"));
    }

    #[test]
    fn a_valid_plan_round_trips() {
        let plan = check_with(valid()).unwrap();

        assert_eq!(
            plan.entities,
            vec![PlanEntity {
                name: "kopia".to_owned(),
                kind: EntityKind::Service
            }]
        );
        assert_eq!(
            plan.signals,
            vec![Signal::Errors, Signal::Jobs, Signal::Activity]
        );
        assert_eq!(
            plan.sources,
            vec!["victoriametrics".to_owned(), "victorialogs".to_owned()]
        );

        let value = serde_json::to_value(&plan).unwrap();
        let round: Plan = serde_json::from_value(value).unwrap();
        assert_eq!(plan, round);
        assert_eq!(
            serde_json::to_value(plan.entities[0].kind).unwrap(),
            "service"
        );
    }

    #[test]
    fn activity_is_always_added() {
        let mut v = valid();
        v["signals"] = json!(["activity", "errors", "errors"]);

        let plan = check_with(v).unwrap();
        assert_eq!(plan.signals, vec![Signal::Activity, Signal::Errors]);
    }

    #[test]
    fn hostile_names_are_refused() {
        let bad = [
            "kopia\"} or {job=~\".*",
            "a b",
            "",
            &"x".repeat(65),
            "kopia|.*",
            "kop\nia",
        ];
        for name in bad {
            let mut v = valid();
            v["entities"][0]["name"] = json!(name);
            assert_eq!(check_with(v), Err(PlanRefusal::EntityName));
        }

        let good = ["kube-system/traefik", "postgres/cnpg-pg", "app.v2:8080"];
        for name in good {
            let mut v = valid();
            v["entities"][0]["name"] = json!(name);
            assert!(check_with(v).is_ok());
        }
    }

    #[test]
    fn unknown_kind_is_refused() {
        let mut v = valid();
        v["entities"][0]["kind"] = json!("pod");
        assert_eq!(check_with(v), Err(PlanRefusal::EntityKind));

        let mut v = valid();
        v["entities"] = json!([]);
        assert!(check_with(v).expect("ok").entities.is_empty());

        let mut v = valid();
        v["entities"] = json!([
            {"name": "a", "kind": "service"},
            {"name": "b", "kind": "service"},
            {"name": "c", "kind": "service"},
            {"name": "d", "kind": "service"},
            {"name": "e", "kind": "service"},
            {"name": "f", "kind": "service"}
        ]);
        assert_eq!(check_with(v), Err(PlanRefusal::Entities));

        let mut v = valid();
        v["entities"] = json!(["kopia"]);
        assert_eq!(check_with(v), Err(PlanRefusal::Entities));
    }

    #[test]
    fn window_is_bounded() {
        let mut v = valid();
        v["window"] = json!({
            "start": "2026-11-12T20:00:00Z",
            "end": "2026-11-12T20:00:00Z"
        });
        assert_eq!(check_with(v), Err(PlanRefusal::Window));

        let mut v = valid();
        v["window"] = json!({
            "start": "2026-11-13T06:00:00Z",
            "end": "2026-11-12T20:00:00Z"
        });
        assert_eq!(check_with(v), Err(PlanRefusal::Window));

        let mut v = valid();
        v["window"] = json!({
            "start": "yesterday",
            "end": "2026-11-13T06:00:00Z"
        });
        assert_eq!(check_with(v), Err(PlanRefusal::Window));

        let mut v = valid();
        v["window"] = json!({
            "start": "2026-11-04T06:00:00Z",
            "end": "2026-11-12T06:00:00Z"
        });
        assert_eq!(check_with(v), Err(PlanRefusal::WindowTooLong));

        let mut v = valid();
        v["window"] = json!({
            "start": "2026-11-05T06:00:00Z",
            "end": "2026-11-12T06:00:00Z"
        });
        assert!(check_with(v).is_ok());

        let mut v = valid();
        v["window"] = json!({
            "start": "2026-11-13T10:00:00Z",
            "end": "2026-11-13T14:00:00Z"
        });
        let plan = check_with(v).unwrap();
        assert_eq!(
            plan.window.start,
            Utc.with_ymd_and_hms(2026, 11, 13, 10, 0, 0).unwrap()
        );
        assert_eq!(
            plan.window.end,
            Utc.with_ymd_and_hms(2026, 11, 13, 12, 0, 0).unwrap()
        );

        let mut v = valid();
        v["window"] = json!({
            "start": "2026-11-13T12:30:00Z",
            "end": "2026-11-13T14:00:00Z"
        });
        assert_eq!(check_with(v), Err(PlanRefusal::WindowOutOfRange));

        let mut v = valid();
        v["window"] = json!({
            "start": "2026-08-13T12:00:00Z",
            "end": "2026-08-14T12:00:00Z"
        });
        assert_eq!(check_with(v), Err(PlanRefusal::WindowOutOfRange));

        let mut v = valid();
        v["window"] = json!({
            "start": "2026-11-13T11:00:00Z",
            "end": "2026-11-13T12:30:00Z"
        });
        assert!(check_with(v).is_ok());

        let mut v = valid();
        v["window"] = json!({
            "start": "2026-11-12T21:00:00+01:00",
            "end": "2026-11-13T06:00:00Z"
        });
        let plan = check_with(v).unwrap();
        assert_eq!(
            plan.window.start,
            Utc.with_ymd_and_hms(2026, 11, 12, 20, 0, 0).unwrap()
        );
    }

    #[test]
    fn baseline_precedes_the_window() {
        let plan = check_with(valid()).unwrap();
        let baseline = plan.window.baseline();

        assert_eq!(
            baseline.start,
            Utc.with_ymd_and_hms(2026, 11, 12, 10, 0, 0).unwrap()
        );
        assert_eq!(
            baseline.end,
            Utc.with_ymd_and_hms(2026, 11, 12, 20, 0, 0).unwrap()
        );
    }

    #[test]
    fn unknown_signal_is_refused() {
        let mut v = valid();
        v["signals"] = json!(["latency"]);
        assert_eq!(check_with(v), Err(PlanRefusal::Signals));

        let mut v = valid();
        v["signals"] = json!([]);
        assert_eq!(check_with(v), Err(PlanRefusal::Signals));

        let mut v = valid();
        v["signals"] = json!([
            "errors",
            "restarts",
            "jobs",
            "saturation",
            "availability",
            "activity"
        ]);
        assert_eq!(check_with(v), Err(PlanRefusal::Signals));

        let mut v = valid();
        v["signals"] = json!("errors");
        assert_eq!(check_with(v), Err(PlanRefusal::Signals));
    }

    #[test]
    fn sources_outside_the_run_are_refused() {
        let mut v = valid();
        v["sources"] = json!(["grafana"]);
        assert_eq!(check_with(v), Err(PlanRefusal::Sources));

        let mut v = valid();
        v["sources"] = json!([]);
        assert_eq!(check_with(v), Err(PlanRefusal::Sources));

        let mut v = valid();
        v["sources"] = json!(["victoriametrics", "victoriametrics"]);
        let plan = check_with(v).unwrap();
        assert_eq!(plan.sources, vec!["victoriametrics".to_owned()]);

        // Plans used to carry keywords; a model that still sends them must not be refused.
        let mut v = valid();
        v["keywords"] = json!(["backup"]);
        assert!(check_with(v).is_ok());
    }

    #[test]
    fn unknown_is_sanitised_never_refused() {
        let mut v = valid();
        let long = "x".repeat(300);
        v["unknown"] = json!(["a\nb", long]);
        let plan = check_with(v).unwrap();
        assert_eq!(plan.unknown, vec!["ab".to_owned(), "x".repeat(200)]);

        let mut v = valid();
        v["unknown"] = json!(5);
        let plan = check_with(v).unwrap();
        assert!(plan.unknown.is_empty());

        let mut v = valid();
        let twelve: Vec<String> = (0..12).map(|i| format!("u{i}")).collect();
        v["unknown"] = json!(twelve);
        let plan = check_with(v).unwrap();
        assert_eq!(plan.unknown.len(), 10);
    }

    #[test]
    fn not_an_object_is_refused() {
        assert_eq!(
            check("[]", now(), &sources(), &[]),
            Err(PlanRefusal::NotAnObject)
        );
        assert_eq!(
            check("null", now(), &sources(), &[]),
            Err(PlanRefusal::NotAnObject)
        );
        assert_eq!(
            check("not json", now(), &sources(), &[]),
            Err(PlanRefusal::NotAnObject)
        );
    }

    #[test]
    fn schema_names_every_signal_and_kind() {
        let schema = schema();

        let signals = &schema["properties"]["signals"]["items"]["enum"];
        let signals = signals.as_array().unwrap();
        assert_eq!(signals.len(), 6);
        assert!(signals.iter().any(|s| s == "activity"));

        let kinds = &schema["properties"]["entities"]["items"]["properties"]["kind"]["enum"];
        let kinds = kinds.as_array().unwrap();
        assert_eq!(kinds.len(), 11);
        assert!(kinds.iter().any(|s| s == "alert_rule"));

        assert_eq!(schema["required"], json!(["entities", "signals"]));
    }

    #[test]
    fn regex_literal_escapes_dots() {
        assert_eq!(regex_literal("app.v2"), "app\\.v2");
        assert_eq!(regex_literal("kopia"), "kopia");
    }

    #[test]
    fn a_valid_call_is_checked_and_gets_the_window() {
        let schema = es_search_schema();
        let tools = es_search_tools(&schema);

        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!([{
            "source": "es",
            "tool": "search",
            "arguments": {
                "index": "logs-*",
                "query_body": {
                    "query": {
                        "range": {
                            "@timestamp": {
                                "gte": "x",
                                "lte": "y"
                            }
                        }
                    }
                }
            },
            "subject": "kopia",
            "signal": "errors",
            "time": {
                "start": "/query_body/query/range/@timestamp/gte",
                "end": "/query_body/query/range/@timestamp/lte"
            }
        }]);

        let plan = check(&v.to_string(), now(), &es_sources(), &tools).unwrap();
        assert_eq!(plan.calls.len(), 1);
        assert_eq!(
            plan.calls[0]
                .arguments
                .pointer("/query_body/query/range/@timestamp/gte")
                .unwrap(),
            &json!("2026-11-12T20:00:00Z")
        );
        assert_eq!(
            plan.calls[0]
                .arguments
                .pointer("/query_body/query/range/@timestamp/lte")
                .unwrap(),
            &json!("2026-11-13T06:00:00Z")
        );
    }

    #[test]
    fn epoch_fields_keep_their_unit() {
        let window = Window {
            start: Utc.with_ymd_and_hms(2026, 11, 12, 20, 0, 0).unwrap(),
            end: Utc.with_ymd_and_hms(2026, 11, 13, 6, 0, 0).unwrap(),
        };
        let time = TimeFields {
            start: "/from".to_owned(),
            end: "/to".to_owned(),
        };
        let args = json!({
            "from": 1700000000000_i64,
            "to": 1700000000
        });

        let out = at_window(&args, &time, &window);
        assert_eq!(out["from"], json!(window.start.timestamp_millis()));
        assert_eq!(out["to"], json!(window.end.timestamp()));
    }

    #[test]
    fn unknown_tool_is_refused() {
        let schema = es_search_schema();
        let tools = es_search_tools(&schema);

        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!([{
            "source": "es",
            "tool": "other",
            "arguments": {"index": "logs-*", "query_body": {}},
            "subject": "kopia",
            "signal": "errors",
            "time": {"start": "/index", "end": "/index"}
        }]);

        assert_eq!(
            check(&v.to_string(), now(), &es_sources(), &tools),
            Err(PlanRefusal::CallTool)
        );
    }

    #[test]
    fn unknown_top_level_key_is_refused() {
        let schema = es_search_schema();
        let tools = es_search_tools(&schema);

        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!([{
            "source": "es",
            "tool": "search",
            "arguments": {"index": "logs-*", "query_body": {}, "extra": 1},
            "subject": "kopia",
            "signal": "errors",
            "time": {"start": "/index", "end": "/index"}
        }]);

        assert_eq!(
            check(&v.to_string(), now(), &es_sources(), &tools),
            Err(PlanRefusal::CallArguments)
        );
    }

    #[test]
    fn missing_required_is_refused() {
        let schema = es_search_schema();
        let tools = es_search_tools(&schema);

        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!([{
            "source": "es",
            "tool": "search",
            "arguments": {"index": "logs-*"},
            "subject": "kopia",
            "signal": "errors",
            "time": {"start": "/index", "end": "/index"}
        }]);

        assert_eq!(
            check(&v.to_string(), now(), &es_sources(), &tools),
            Err(PlanRefusal::CallArguments)
        );
    }

    #[test]
    fn wrong_type_is_refused() {
        let schema = es_search_schema();
        let tools = es_search_tools(&schema);

        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!([{
            "source": "es",
            "tool": "search",
            "arguments": {"index": 1, "query_body": {}},
            "subject": "kopia",
            "signal": "errors",
            "time": {"start": "/index", "end": "/index"}
        }]);

        assert_eq!(
            check(&v.to_string(), now(), &es_sources(), &tools),
            Err(PlanRefusal::CallArguments)
        );
    }

    #[test]
    fn enum_is_enforced() {
        let schema = json!({
            "type": "object",
            "properties": {
                "mode": { "type": "string", "enum": ["a"] }
            },
            "required": ["mode"]
        });
        let tools = [ToolSchema {
            source: "es",
            tool: "search",
            schema: &schema,
        }];

        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!([{
            "source": "es",
            "tool": "search",
            "arguments": {"mode": "b"},
            "subject": "kopia",
            "signal": "errors",
            "time": {"start": "/mode", "end": "/mode"}
        }]);

        assert_eq!(
            check(&v.to_string(), now(), &es_sources(), &tools),
            Err(PlanRefusal::CallArguments)
        );
    }

    #[test]
    fn time_pointer_must_exist() {
        let schema = es_search_schema();
        let tools = es_search_tools(&schema);

        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!([{
            "source": "es",
            "tool": "search",
            "arguments": {"index": "logs-*", "query_body": {}},
            "subject": "kopia",
            "signal": "errors",
            "time": {"start": "/missing", "end": "/index"}
        }]);

        assert_eq!(
            check(&v.to_string(), now(), &es_sources(), &tools),
            Err(PlanRefusal::CallTime)
        );
    }

    #[test]
    fn a_call_without_time_keeps_its_arguments() {
        let schema = es_search_schema();
        let tools = es_search_tools(&schema);

        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!([{
            "source": "es",
            "tool": "search",
            "arguments": {"index": "logs-*", "query_body": {}},
            "subject": "kopia",
            "signal": "errors"
        }]);

        let plan = check(&v.to_string(), now(), &es_sources(), &tools).expect("valid plan");
        assert_eq!(plan.calls[0].time, None);
        assert_eq!(
            plan.calls[0].arguments,
            json!({"index": "logs-*", "query_body": {}})
        );
    }

    #[test]
    fn same_pointer_twice_is_refused() {
        let schema = es_search_schema();
        let tools = es_search_tools(&schema);

        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!([{
            "source": "es",
            "tool": "search",
            "arguments": {"index": "logs-*", "query_body": {}},
            "subject": "kopia",
            "signal": "errors",
            "time": {"start": "/index", "end": "/index"}
        }]);

        assert_eq!(
            check(&v.to_string(), now(), &es_sources(), &tools),
            Err(PlanRefusal::CallTime)
        );
    }

    #[test]
    fn too_many_calls_are_refused() {
        let schema = es_search_schema();
        let tools = es_search_tools(&schema);

        let calls: Vec<Value> = (0..9)
            .map(|i| {
                json!({
                    "source": "es",
                    "tool": "search",
                    "arguments": {"q": i},
                    "subject": "s",
                    "signal": "errors",
                    "time": {"start": "/q", "end": "/q"}
                })
            })
            .collect();

        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!(calls);

        assert_eq!(
            check(&v.to_string(), now(), &es_sources(), &tools),
            Err(PlanRefusal::Calls)
        );
    }

    #[test]
    fn deep_nesting_is_refused() {
        let mut schema = json!({"type": "object"});
        let mut value = json!({});
        for _ in 0..10 {
            schema = json!({"type": "object", "properties": {"a": schema}});
            value = json!({"a": value});
        }

        let tools = [ToolSchema {
            source: "es",
            tool: "search",
            schema: &schema,
        }];

        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!([{
            "source": "es",
            "tool": "search",
            "arguments": value,
            "subject": "kopia",
            "signal": "errors",
            "time": {"start": "/a", "end": "/a"}
        }]);

        assert_eq!(
            check(&v.to_string(), now(), &es_sources(), &tools),
            Err(PlanRefusal::CallArguments)
        );
    }

    #[test]
    fn oversized_arguments_are_refused() {
        let schema = json!({});
        let tools = [ToolSchema {
            source: "es",
            tool: "search",
            schema: &schema,
        }];

        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!([{
            "source": "es",
            "tool": "search",
            "arguments": {"big": "x".repeat(4000), "small": 1},
            "subject": "kopia",
            "signal": "errors",
            "time": {"start": "/big", "end": "/small"}
        }]);

        assert_eq!(
            check(&v.to_string(), now(), &es_sources(), &tools),
            Err(PlanRefusal::CallArguments)
        );
    }

    #[test]
    fn plans_without_calls_still_parse() {
        let plan: Plan = serde_json::from_value(valid()).unwrap();
        assert!(plan.calls.is_empty());
    }

    #[test]
    fn a_tool_prefixed_with_its_source_is_accepted() {
        let schema = es_search_schema();
        let tools = es_search_tools(&schema);

        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!([{
            "source": "es",
            "tool": "es/search",
            "arguments": {"index": "logs-*", "query_body": {"from": "x", "to": "y"}},
            "subject": "kopia",
            "signal": "errors",
            "time": {"start": "/query_body/from", "end": "/query_body/to"}
        }]);

        let plan = check(&v.to_string(), now(), &es_sources(), &tools).unwrap();
        assert_eq!(plan.calls[0].tool, "search");
    }

    #[test]
    fn a_tool_prefixed_with_another_source_is_refused() {
        let schema = es_search_schema();
        let tools = es_search_tools(&schema);

        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!([{
            "source": "es",
            "tool": "other/search",
            "arguments": {"index": "logs-*", "query_body": {"from": "x", "to": "y"}},
            "subject": "kopia",
            "signal": "errors",
            "time": {"start": "/query_body/from", "end": "/query_body/to"}
        }]);

        assert_eq!(
            check(&v.to_string(), now(), &es_sources(), &tools),
            Err(PlanRefusal::CallTool)
        );
    }

    #[test]
    fn a_time_pointer_from_the_call_object_is_accepted() {
        let schema = es_search_schema();
        let tools = es_search_tools(&schema);

        let mut v = valid();
        v["sources"] = json!(["es"]);
        v["calls"] = json!([{
            "source": "es",
            "tool": "search",
            "arguments": {"index": "logs-*", "query_body": {"from": "x", "to": "y"}},
            "subject": "kopia",
            "signal": "errors",
            "time": {"start": "/arguments/query_body/from", "end": "/arguments/query_body/to"}
        }]);

        let plan = check(&v.to_string(), now(), &es_sources(), &tools).unwrap();
        assert_eq!(
            plan.calls[0].time,
            Some(TimeFields {
                start: "/query_body/from".into(),
                end: "/query_body/to".into(),
            })
        );
        assert_eq!(
            plan.calls[0].arguments["query_body"]["from"],
            json!("2026-11-12T20:00:00Z")
        );
        assert_eq!(
            plan.calls[0].arguments["query_body"]["to"],
            json!("2026-11-13T06:00:00Z")
        );
    }
}
