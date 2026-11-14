//! The model's reading of a question: entities, window, signals, sources, keywords. Checked here before any query is built from it (no IO).

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::memory::EntityKind;

/// Maximum entities in a plan.
pub const PLAN_MAX_ENTITIES: usize = 5;
/// Maximum explicit signals in a plan before `Activity` is appended.
pub const PLAN_MAX_SIGNALS: usize = 5;
/// Maximum keywords in a plan.
pub const PLAN_MAX_KEYWORDS: usize = 8;
/// Maximum entity name length in characters.
pub const NAME_MAX_CHARS: usize = 64;
/// Maximum keyword length in characters.
pub const KEYWORD_MAX_CHARS: usize = 40;
/// Maximum window span in days.
pub const WINDOW_MAX_DAYS: i64 = 7;
/// How far back a window may end, in days.
pub const WINDOW_LOOKBACK_DAYS: i64 = 90;
/// Maximum unknown items kept for display.
pub const UNKNOWN_MAX: usize = 10;
/// Maximum unknown item length in characters after sanitising.
pub const UNKNOWN_MAX_CHARS: usize = 200;

const SOURCE_MAX: usize = 8;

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
    /// Plain keywords, deduplicated.
    pub keywords: Vec<String>,
    /// What the model could not place; shown to the user, never queried.
    pub unknown: Vec<String>,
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
    Keywords,
}

impl PlanRefusal {
    /// A sentence the model can act on.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::NotAnObject => {
                "The plan must be one JSON object with entities, window, signals, sources, keywords and unknown."
            }
            Self::Entities => "Give 1 to 5 entities, each an object with a name and a kind.",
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
                "The window must end within the last 90 days and not more than one hour in the future."
            }
            Self::Signals => {
                "signals: 1 to 5 of errors, restarts, jobs, saturation, availability, activity."
            }
            Self::Sources => {
                "sources: 1 to 8 ids among the sources enabled for this turn, listed in the question."
            }
            Self::Keywords => {
                "keywords: at most 8 plain words of 2 to 40 characters (letters, digits, - _ . / :)."
            }
        }
    }
}

/// Parse and check the model's plan text. `now` bounds the window; `sources` are the source ids
/// enabled for this turn. Unknown JSON fields are ignored; `keywords` and `unknown` may be absent.
pub fn check(text: &str, now: DateTime<Utc>, sources: &[String]) -> Result<Plan, PlanRefusal> {
    let value = serde_json::from_str::<Value>(text).map_err(|_| PlanRefusal::NotAnObject)?;
    let Value::Object(_) = value else {
        return Err(PlanRefusal::NotAnObject);
    };

    let entities = entities_of(value.get("entities"))?;
    let window = window_of(value.get("window"), now)?;
    let signals = signals_of(value.get("signals"))?;
    let sources = sources_of(value.get("sources"), sources)?;
    let keywords = keywords_of(value.get("keywords"))?;
    let unknown = unknown_of(value.get("unknown"));

    Ok(Plan {
        entities,
        window,
        signals,
        sources,
        keywords,
        unknown,
    })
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
            "keywords": {
                "type": "array",
                "maxItems": PLAN_MAX_KEYWORDS,
                "items": { "type": "string" }
            },
            "unknown": {
                "type": "array",
                "items": { "type": "string" }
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

fn entities_of(v: Option<&Value>) -> Result<Vec<PlanEntity>, PlanRefusal> {
    let Some(Value::Array(items)) = v else {
        return Err(PlanRefusal::Entities);
    };
    if items.is_empty() || items.len() > PLAN_MAX_ENTITIES {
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
        if !plain(name, 1, NAME_MAX_CHARS) {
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

    let Some(max_end) = now.checked_add_signed(TimeDelta::hours(1)) else {
        return Err(PlanRefusal::WindowOutOfRange);
    };
    let Some(min_end) = now.checked_sub_signed(TimeDelta::days(WINDOW_LOOKBACK_DAYS)) else {
        return Err(PlanRefusal::WindowOutOfRange);
    };
    if end > max_end || end < min_end {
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

fn keywords_of(v: Option<&Value>) -> Result<Vec<String>, PlanRefusal> {
    if v.is_none() || matches!(v, Some(Value::Null)) {
        return Ok(Vec::new());
    }

    let Some(items) = v.and_then(strings_of) else {
        return Err(PlanRefusal::Keywords);
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let keyword = item.trim();
        if !plain(keyword, 2, KEYWORD_MAX_CHARS) {
            return Err(PlanRefusal::Keywords);
        }
        if !out.contains(&keyword.to_owned()) {
            out.push(keyword.to_owned());
        }
    }
    // Every keyword is still checked; only the excess is dropped, since refusing a plan for a
    // ninth keyword costs a model call for no safety gain.
    out.truncate(PLAN_MAX_KEYWORDS);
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

    fn valid() -> Value {
        json!({
            "entities": [{"name": "kopia", "kind": "service"}],
            "window": {"start": "2026-11-12T20:00:00Z", "end": "2026-11-13T06:00:00Z"},
            "signals": ["errors", "jobs"],
            "sources": ["victoriametrics", "victorialogs"],
            "keywords": ["backup", "snapshot"],
            "unknown": []
        })
    }

    fn check_with(v: Value) -> Result<Plan, PlanRefusal> {
        check(&v.to_string(), now(), &sources())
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
        assert_eq!(
            plan.keywords,
            vec!["backup".to_owned(), "snapshot".to_owned()]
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
        assert_eq!(check_with(v), Err(PlanRefusal::Entities));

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
    }

    #[test]
    fn keywords_are_plain_words() {
        let mut v = valid();
        v["keywords"] = json!(["backup", "a"]);
        assert_eq!(check_with(v), Err(PlanRefusal::Keywords));

        let mut v = valid();
        v["keywords"] = json!(["back up"]);
        assert_eq!(check_with(v), Err(PlanRefusal::Keywords));

        let mut v = valid();
        v["keywords"] = json!(["x\"}"]);
        assert_eq!(check_with(v), Err(PlanRefusal::Keywords));

        let mut v = valid();
        let nine: Vec<String> = (0..9).map(|i| format!("k{i}")).collect();
        v["keywords"] = json!(nine);
        assert_eq!(check_with(v).unwrap().keywords.len(), PLAN_MAX_KEYWORDS);

        let mut v = valid();
        v["keywords"] = json!(["k0", "k1", "k2", "k3", "k4", "k5", "k6", "k7", "x\"}"]);
        assert_eq!(check_with(v), Err(PlanRefusal::Keywords));

        let mut v = valid();
        v.as_object_mut().unwrap().remove("keywords");
        let plan = check_with(v).unwrap();
        assert!(plan.keywords.is_empty());

        let mut v = valid();
        v["keywords"] = json!(null);
        let plan = check_with(v).unwrap();
        assert!(plan.keywords.is_empty());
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
            check("[]", now(), &sources()),
            Err(PlanRefusal::NotAnObject)
        );
        assert_eq!(
            check("null", now(), &sources()),
            Err(PlanRefusal::NotAnObject)
        );
        assert_eq!(
            check("not json", now(), &sources()),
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
}
