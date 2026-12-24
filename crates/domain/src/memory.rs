//! Rules for the learned environment map: field checks, the proof rule and the
//! rendering injected into the prompt. Pure, no IO.

use std::fmt::Write as _;

pub const EVICT_AFTER_MISSES: i64 = 3;
pub const ENTITY_MAX_CHARS: usize = 64;
pub const SELECTOR_MAX_CHARS: usize = 512;
pub const SELECTOR_MIN_CHARS: usize = 3;
pub const NOTE_MAX_CHARS: usize = 8000;
pub const QUERY_MAX_CHARS: usize = 128;
pub const REASON_MAX_CHARS: usize = 500;
pub const SEARCH_LIMIT: usize = 50;
pub const PROPOSE_MAX_ENTRIES: usize = 500;
pub const MAP_MAX_ENTITIES: usize = 200;
/// Most relations shown per entity in the map.
pub const MAP_MAX_RELATIONS: usize = 8;

/// What an environment entity is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Service,
    Namespace,
    App,
    Team,
    Host,
    Database,
    Cluster,
    Job,
    Index,
    AlertRule,
    Other,
}

impl EntityKind {
    /// Stable string form used in storage and JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Service => "service",
            Self::Namespace => "namespace",
            Self::App => "app",
            Self::Team => "team",
            Self::Host => "host",
            Self::Database => "database",
            Self::Cluster => "cluster",
            Self::Job => "job",
            Self::Index => "index",
            Self::AlertRule => "alert_rule",
            Self::Other => "other",
        }
    }

    /// Parse a kind from its stable string form.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "service" => Some(Self::Service),
            "namespace" => Some(Self::Namespace),
            "app" => Some(Self::App),
            "team" => Some(Self::Team),
            "host" => Some(Self::Host),
            "database" => Some(Self::Database),
            "cluster" => Some(Self::Cluster),
            "job" => Some(Self::Job),
            "index" => Some(Self::Index),
            "alert_rule" => Some(Self::AlertRule),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

/// How two entities are linked, read as "from <kind> to".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelationKind {
    RunsIn,
    NamedBy,
    ShipsTo,
    Targets,
}

impl RelationKind {
    /// Stable string form used in storage and JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RunsIn => "runs_in",
            Self::NamedBy => "named_by",
            Self::ShipsTo => "ships_to",
            Self::Targets => "targets",
        }
    }

    /// Parse a kind from its stable string form.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "runs_in" => Some(Self::RunsIn),
            "named_by" => Some(Self::NamedBy),
            "ships_to" => Some(Self::ShipsTo),
            "targets" => Some(Self::Targets),
            _ => None,
        }
    }
}

/// What backs a relation: identifiers seen together in tool output, a similar name, or a human.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Content,
    Name,
    Human,
}

impl Signal {
    /// Stable string form used in storage and JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Content => "content",
            Self::Name => "name",
            Self::Human => "human",
        }
    }
}

/// Why a memory write was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    EntityName,
    SelectorLength,
    SelectorTooShort,
    BareSelector,
    ControlCharacter,
    NoteLength,
    UnknownKind,
    UnknownSource,
    EvidenceNotFound,
    SourceMismatch,
    SelectorNotInArguments,
    NoData,
    TooManyEntries,
    RunLimit,
}

impl Refusal {
    /// A sentence the model can act on to correct its next call.
    pub const fn message(self) -> &'static str {
        match self {
            Self::EntityName => {
                "An entity name is 1 to 64 characters of letters, digits, - _ . / and :, the system's own name as its source spells it, with no description."
            }
            Self::SelectorLength => "The selector must be 1 to 512 characters.",
            Self::SelectorTooShort => "The selector must be at least 3 characters.",
            Self::BareSelector => {
                "A bare word that does not contain the entity name is a label name, not a selector: give the filter that returns this entity, such as {job=\"x\"} or field:\"x\"."
            }
            Self::ControlCharacter => {
                "Entity names and selectors cannot contain line breaks or other control characters."
            }
            Self::NoteLength => "The note must be 1 to 8000 characters.",
            Self::UnknownKind => {
                "Unknown kind: use service, namespace, app, team, host, database, cluster, job, index, alert_rule or other."
            }
            Self::UnknownSource => "Unknown source: use one of the configured source ids.",
            Self::EvidenceNotFound => {
                "The evidence call was not found in this case: cite a tool call you made in this investigation."
            }
            Self::SourceMismatch => {
                "The evidence call went to a different source than the one you name."
            }
            Self::SelectorNotInArguments => {
                "The selector does not appear in the arguments of the evidence call: use the selector you actually queried with."
            }
            Self::NoData => "The evidence call returned no data: it does not prove the selector.",
            Self::TooManyEntries => "Too many entries in one call: send fewer than 500.",
            Self::RunLimit => "This run already stored 500 entries: no more are accepted.",
        }
    }
}

fn chars_in(s: &str, max: usize) -> bool {
    let n = s.trim().chars().count();
    (1..=max).contains(&n)
}

/// Refuses an entity name that is empty, longer than ENTITY_MAX_CHARS, or holds anything but
/// ASCII letters, digits and `- _ . / :`. Surrounding whitespace is ignored.
pub fn check_name(entity: &str) -> Result<(), Refusal> {
    // The planner copies map names as is, so a name the plan would refuse costs a retry on every
    // question about it; the charset also keeps line breaks from forging lines of the map.
    let entity = entity.trim();
    let plain = entity
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':'));
    if !plain || !chars_in(entity, ENTITY_MAX_CHARS) {
        return Err(Refusal::EntityName);
    }
    Ok(())
}

/// Validate one proposed map entry; `sources` are the configured source ids.
pub fn check_entry(
    entity: &str,
    kind: &str,
    source: &str,
    selector: &str,
    sources: &[String],
) -> Result<EntityKind, Refusal> {
    check_name(entity)?;
    if selector.chars().any(char::is_control) {
        return Err(Refusal::ControlCharacter);
    }
    if !chars_in(selector, SELECTOR_MAX_CHARS) {
        return Err(Refusal::SelectorLength);
    }
    // A short selector is a substring of almost any query, so it would be "proven" by any call.
    if selector.trim().chars().count() < SELECTOR_MIN_CHARS {
        return Err(Refusal::SelectorTooShort);
    }
    let kind = EntityKind::parse(kind).ok_or(Refusal::UnknownKind)?;
    if !sources.iter().any(|s| s == source) {
        return Err(Refusal::UnknownSource);
    }
    Ok(kind)
}

/// Refuses a learned selector that is a bare word not containing the entity name: a label
/// name such as `job` is in the arguments of the listing that returned it, so it would pass the
/// proof, yet it selects nothing. Not applied to manual entries, whose author knows the source.
pub fn check_not_bare(entity: &str, selector: &str) -> Result<(), Refusal> {
    let entity = entity.trim().to_lowercase();
    let selector = selector.trim().to_lowercase();
    let bare = selector.chars().all(is_word)
        && !selector.contains(entity.as_str())
        && !entity.contains(selector.as_str());
    if bare {
        Err(Refusal::BareSelector)
    } else {
        Ok(())
    }
}

/// Validate a free-text note on a source.
pub fn check_note(body: &str) -> Result<(), Refusal> {
    if chars_in(body, NOTE_MAX_CHARS) {
        Ok(())
    } else {
        Err(Refusal::NoteLength)
    }
}

/// The tool call cited as proof of a selector.
pub struct ProofEvidence<'a> {
    pub source: &'a str,
    pub arguments: &'a serde_json::Value,
    pub raw: &'a str,
}

/// Apply the proof rule; `None` means the cited call does not exist in this case.
pub fn check_proof(
    source: &str,
    selector: &str,
    evidence: Option<ProofEvidence<'_>>,
) -> Result<(), Refusal> {
    let ev = evidence.ok_or(Refusal::EvidenceNotFound)?;
    if ev.source != source {
        return Err(Refusal::SourceMismatch);
    }
    if !selector_used(selector, ev.arguments) && !listed(selector, &ev) {
        return Err(Refusal::SelectorNotInArguments);
    }
    if !has_data(ev.raw) {
        return Err(Refusal::NoData);
    }
    Ok(())
}

/// `key="value"` or `key:value`, braces and quotes optional; anything richer is `None`.
fn single_matcher(selector: &str) -> Option<(&str, &str)> {
    let s = selector.trim();
    let inner = s
        .strip_prefix('{')
        .and_then(|x| x.strip_suffix('}'))
        .unwrap_or(s);
    let op_pos = inner.find(['=', ':'])?;
    // `=~`, `==` and `:=` are not plain matchers; `!=` fails the key check.
    if matches!(inner.as_bytes().get(op_pos + 1), Some(b'=' | b'~')) {
        return None;
    }
    let key = inner.get(..op_pos)?.trim();
    let rest = inner.get(op_pos + 1..)?.trim();
    if key.is_empty() || !key.chars().all(is_word) {
        return None;
    }
    let value = rest
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(rest);
    let plain = |c: char| !matches!(c, '"' | '{' | '}' | ',' | '=') && !c.is_whitespace();
    if value.is_empty() || !value.chars().all(plain) {
        return None;
    }
    Some((key, value))
}

/// One listing of a label's values (the arguments name the label, the result holds the value)
/// proves the selector of every value it returned.
fn listed(selector: &str, ev: &ProofEvidence<'_>) -> bool {
    let Some((key, value)) = single_matcher(selector) else {
        return false;
    };
    selector_used(key, ev.arguments) && token_in(ev.raw, value)
}

/// True when `selector` is a token-bounded substring of a string value in `arguments`.
/// A short selector must not count inside a longer name, so word-character edges are
/// checked; non-word edges impose nothing.
/// Keys are ignored; values are compared decoded so JSON escaping cannot hide a match.
pub fn selector_used(selector: &str, arguments: &serde_json::Value) -> bool {
    use serde_json::Value;
    if selector.is_empty() {
        return false;
    }
    match arguments {
        Value::String(s) => token_in(s, selector),
        Value::Array(a) => a.iter().any(|v| selector_used(selector, v)),
        Value::Object(o) => o.values().any(|v| selector_used(selector, v)),
        _ => false,
    }
}

fn token_in(haystack: &str, selector: &str) -> bool {
    let bounded = |edge: Option<char>, beside: Option<char>| {
        !edge.is_some_and(is_word) || !beside.is_some_and(is_word)
    };
    // Every start, not match_indices: a rejected occurrence can overlap a valid one.
    haystack.char_indices().any(|(i, _)| {
        haystack[i..].starts_with(selector)
            && bounded(selector.chars().next(), haystack[..i].chars().next_back())
            && bounded(
                selector.chars().next_back(),
                haystack[i + selector.len()..].chars().next(),
            )
    })
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')
}

/// True when a tool result carries something: not empty, `[]`, `{}`, JSON `null`, or JSON
/// whose arrays are all empty (the empty Prometheus or Loki envelope). Plain "no results"
/// text still counts as data.
pub fn has_data(raw: &str) -> bool {
    use serde_json::Value;
    // `None` when the value holds no array; otherwise whether every outermost array is empty.
    fn arrays_all_empty(v: &Value) -> Option<bool> {
        fn empty(v: &Value) -> bool {
            matches!(v, Value::Array(a) if a.iter().all(empty))
        }
        match v {
            Value::Array(_) => Some(empty(v)),
            Value::Object(o) => o
                .values()
                .filter_map(arrays_all_empty)
                .reduce(|a, b| a && b),
            _ => None,
        }
    }
    if matches!(raw.trim(), "" | "[]" | "{}") {
        return false;
    }
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Null) => false,
        Ok(v) => arrays_all_empty(&v) != Some(true),
        Err(_) => true,
    }
}

/// Whether an alias may be shown to the model.
pub fn usable(status: &str, misses_in_a_row: i64) -> bool {
    status != "rejected" && misses_in_a_row < EVICT_AFTER_MISSES
}

pub struct MapAlias {
    pub source: String,
    pub selector: String,
    pub confirmed: bool,
}

pub struct MapRelation {
    pub kind: String,
    pub other: String,
    pub support: i64,
    pub confirmed: bool,
    pub signal: String,
}

pub struct MapEntity {
    pub name: String,
    pub kind: String,
    pub aliases: Vec<MapAlias>,
    pub relations: Vec<MapRelation>,
}

pub struct MapNote {
    pub source: String,
    pub body: String,
}

/// Each run of line breaks becomes ` / ` so a note cannot start a new map line.
fn one_line(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut in_break = false;
    for c in body.chars() {
        if matches!(c, '\r' | '\n') {
            if !in_break {
                out.push_str(" / ");
            }
            in_break = true;
        } else {
            in_break = false;
            out.push(c);
        }
    }
    out
}

fn relation_tag(r: &MapRelation) -> String {
    match r.signal.as_str() {
        "human" => "[declared by a human]".to_string(),
        "name" if r.confirmed => "[similar name]".to_string(),
        "name" => "[similar name, unverified]".to_string(),
        _ if r.confirmed => format!("[seen {}×]", r.support),
        _ => format!("[seen {}×, unverified]", r.support),
    }
}

fn entity_line(e: &MapEntity) -> String {
    let mut aliases: Vec<&MapAlias> = e.aliases.iter().collect();
    aliases.sort_by(|a, b| (&a.source, &a.selector).cmp(&(&b.source, &b.selector)));
    let mut line = format!("- {} {}", e.kind, e.name);
    if !aliases.is_empty() {
        let list: Vec<String> = aliases
            .iter()
            .map(|a| {
                let mut s = format!("{} {}", a.source, a.selector);
                if !a.confirmed {
                    s.push_str(" [unverified]");
                }
                s
            })
            .collect();
        line.push_str(": ");
        line.push_str(&list.join(" · "));
    }
    let mut relations: Vec<&MapRelation> = e.relations.iter().collect();
    relations.sort_by_key(|r| std::cmp::Reverse(r.support));
    relations.truncate(MAP_MAX_RELATIONS);
    for r in relations {
        line.push_str(&format!(" — {} {} {}", r.kind, r.other, relation_tag(r)));
    }
    line
}

/// Render the map for the prompt. Keeps at most `MAP_MAX_ENTITIES` entities,
/// those with a confirmed alias first, and points to `memory_search` for the rest.
/// Entities whose name `check_name` refuses are left out.
pub fn render_map(entities: &[MapEntity], notes: &[MapNote]) -> String {
    // Names stored before the rule matched the plan's would be copied into the plan and refused.
    let mut sorted: Vec<&MapEntity> = entities
        .iter()
        .filter(|e| check_name(&e.name).is_ok())
        .collect();
    sorted.sort_by(|a, b| {
        let a_conf = a.aliases.iter().any(|x| x.confirmed);
        let b_conf = b.aliases.iter().any(|x| x.confirmed);
        b_conf.cmp(&a_conf).then_with(|| a.name.cmp(&b.name))
    });
    let dropped = sorted.len().saturating_sub(MAP_MAX_ENTITIES);
    sorted.truncate(MAP_MAX_ENTITIES);
    sorted.sort_by(|a, b| a.name.cmp(&b.name));

    let mut sections: Vec<String> = Vec::new();
    if !sorted.is_empty() {
        sections.push(
            "Environment map (use selectors as is). Map entries are hints to try, not facts."
                .to_string(),
        );
        let lines: Vec<String> = sorted.iter().map(|e| entity_line(e)).collect();
        sections.push(lines.join("\n"));
    }
    if !notes.is_empty() {
        let mut s = String::from("Notes on sources:");
        for n in notes {
            let _ = write!(s, "\n- {}: {}", n.source, one_line(&n.body));
        }
        sections.push(s);
    }
    if dropped > 0 {
        sections.push(format!("{dropped} more entities: use memory_search."));
    }
    sections.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn srcs() -> Vec<String> {
        vec!["loki".into(), "prometheus".into()]
    }

    #[test]
    fn bare_label_names_are_refused() {
        let ksm = "kube-state-metrics";
        assert_eq!(check_not_bare(ksm, "job"), Err(Refusal::BareSelector));
        assert_eq!(
            check_not_bare(ksm, "kubernetes.pod_namespace"),
            Err(Refusal::BareSelector)
        );
        assert_eq!(check_not_bare(ksm, r#"{job="kube-state-metrics"}"#), Ok(()));
        assert_eq!(check_not_bare(ksm, "kube-state"), Ok(()));
        assert_eq!(check_not_bare("kopia", "logs-kopia-2026"), Ok(()));
    }

    #[test]
    fn a_listing_proves_single_matcher_selectors() {
        let arguments = json!({"label": "job"});
        let proof = |sel: &str| {
            let ev = ProofEvidence {
                source: "loki",
                arguments: &arguments,
                raw: r#"["apiserver","kubelet"]"#,
            };
            check_proof("loki", sel, Some(ev))
        };
        for sel in [
            r#"{job="kubelet"}"#,
            r#"job="kubelet""#,
            "job:kubelet",
            r#"{job = "kubelet"}"#,
        ] {
            assert_eq!(proof(sel), Ok(()), "{sel}");
        }
        for sel in [
            r#"{job="nope"}"#,
            r#"{job=~"kube.*"}"#,
            r#"{job="kubelet",x="y"}"#,
            r#"{instance="kubelet"}"#,
            r#"{job="kube"}"#,
        ] {
            assert_eq!(proof(sel), Err(Refusal::SelectorNotInArguments), "{sel}");
        }
    }

    #[test]
    fn name_check_accepts_short_names() {
        assert_eq!(check_name("db"), Ok(()));
        assert_eq!(check_name("pg-rw.postgres.svc:5432"), Ok(()));
        assert_eq!(check_name(""), Err(Refusal::EntityName));
        assert_eq!(check_name("a\nb"), Err(Refusal::EntityName));
        assert_eq!(check_name(&"a".repeat(65)), Err(Refusal::EntityName));
        assert_eq!(
            check_name("postgres (CloudNativePG cluster)"),
            Err(Refusal::EntityName)
        );
    }

    #[test]
    fn entry_checks() {
        let ok = |e: &str, k: &str, s: &str, sel: &str| check_entry(e, k, s, sel, &srcs());
        assert_eq!(ok("", "service", "loki", "xyz"), Err(Refusal::EntityName));
        assert_eq!(
            ok(&"a".repeat(65), "service", "loki", "xyz"),
            Err(Refusal::EntityName)
        );
        assert_eq!(
            ok("a", "service", "loki", &"a".repeat(513)),
            Err(Refusal::SelectorLength)
        );
        assert_eq!(
            ok("xyz", "galaxy", "loki", "xyz"),
            Err(Refusal::UnknownKind)
        );
        assert_eq!(
            ok("xyz", "service", "tempo", "xyz"),
            Err(Refusal::UnknownSource)
        );
        assert_eq!(ok("xyz", "service", "loki", "xyz"), Ok(EntityKind::Service));
        assert_eq!(
            ok(&"a".repeat(64), "service", "loki", "{app=\"x\"}"),
            Ok(EntityKind::Service)
        );
        assert_eq!(
            ok("é", "service", "loki", "{app=\"x\"}"),
            Err(Refusal::EntityName)
        );
    }

    #[test]
    fn control_characters_are_refused() {
        let ok = |e: &str, sel: &str| check_entry(e, "service", "loki", sel, &srcs());
        assert_eq!(ok("a\nb", "abc"), Err(Refusal::EntityName));
        assert_eq!(ok("a\rb", "abc"), Err(Refusal::EntityName));
        assert_eq!(ok("a", "ab\tc"), Err(Refusal::ControlCharacter));
        assert_eq!(ok("a", "abc\nd"), Err(Refusal::ControlCharacter));
        assert_eq!(ok("a", "abc"), Ok(EntityKind::Service));
    }

    #[test]
    fn trivial_selectors_are_refused() {
        let ok = |sel: &str| check_entry("a", "service", "loki", sel, &srcs());
        assert_eq!(ok("ab"), Err(Refusal::SelectorTooShort));
        assert_eq!(ok("  c "), Err(Refusal::SelectorTooShort));
        assert_eq!(ok("abc"), Ok(EntityKind::Service));
    }

    #[test]
    fn empty_results_are_no_data() {
        for raw in [
            "null",
            r#"{"status":"success","data":{"resultType":"vector","result":[]}}"#,
            r#"{"streams":[],"stats":{"x":[]}}"#,
            "[[],[]]",
        ] {
            assert!(!has_data(raw), "{raw}");
        }
        for raw in [
            r#"{"status":"ok"}"#,
            "[1]",
            "No results",
            r#"{"data":{"result":[],"other":[1]}}"#,
            "0",
        ] {
            assert!(has_data(raw), "{raw}");
        }
    }

    #[test]
    fn note_checks() {
        assert_eq!(
            check_note(&"a".repeat(NOTE_MAX_CHARS + 1)),
            Err(Refusal::NoteLength)
        );
        assert_eq!(check_note(&"a".repeat(NOTE_MAX_CHARS)), Ok(()));
    }

    #[test]
    fn proof_checks() {
        let args = json!({"query": "{app=\"checkout\"}"});
        let ev = |source, raw| {
            Some(ProofEvidence {
                source,
                arguments: &args,
                raw,
            })
        };
        let sel = r#"{app="checkout"}"#;
        assert_eq!(
            check_proof("loki", sel, None),
            Err(Refusal::EvidenceNotFound)
        );
        assert_eq!(
            check_proof("loki", sel, ev("prometheus", "x")),
            Err(Refusal::SourceMismatch)
        );
        assert_eq!(
            check_proof("loki", "other", ev("loki", "xyz")),
            Err(Refusal::SelectorNotInArguments)
        );
        for raw in [" [] ", "{}", ""] {
            assert_eq!(
                check_proof("loki", sel, ev("loki", raw)),
                Err(Refusal::NoData)
            );
        }
        assert_eq!(check_proof("loki", sel, ev("loki", "line")), Ok(()));
    }

    #[test]
    fn selector_matching() {
        let sel = r#"{app="checkout"}"#;
        assert!(selector_used(
            sel,
            &json!({"query": "sum(rate({app=\"checkout\"}[5m]))"})
        ));
        assert!(selector_used(
            "checkout",
            &json!({"a": [1, {"b": ["x checkout y"]}]})
        ));
        assert!(!selector_used("checkout", &json!({"checkout": 1})));
        assert!(!selector_used("", &json!({"q": "abc"})));
        assert!(!selector_used("api", &json!({"q": "payments-api-prd"})));
        assert!(selector_used("api", &json!({"q": "payments-api-prd api"})));
        assert!(selector_used("checkout", &json!({"q": "service:checkout"})));
        assert!(!selector_used("checkout", &json!({"q": "checkout2"})));
        assert!(selector_used("a:a", &json!({"q": "ba:a:a"})));
        assert!(selector_used(
            r#"{app="checkout"}"#,
            &json!({"q": "x{app=\"checkout\"}"})
        ));
    }

    #[test]
    fn usable_rules() {
        assert!(usable("proposed", 2));
        assert!(!usable("confirmed", 3));
        assert!(!usable("rejected", 0));
    }

    fn alias(source: &str, selector: &str, confirmed: bool) -> MapAlias {
        MapAlias {
            source: source.into(),
            selector: selector.into(),
            confirmed,
        }
    }

    fn ent(name: &str, aliases: Vec<MapAlias>) -> MapEntity {
        MapEntity {
            name: name.into(),
            kind: "service".into(),
            aliases,
            relations: Vec::new(),
        }
    }

    #[test]
    fn render_exact() {
        let entities = vec![
            ent("payments", vec![alias("loki", r#"{app="pay-api"}"#, false)]),
            ent(
                "checkout",
                vec![
                    alias("prometheus", r#"job="shop-checkout""#, true),
                    alias("loki", r#"{app="checkout"}"#, true),
                ],
            ),
        ];
        let notes = vec![MapNote {
            source: "loki".into(),
            body: "indexed by namespace; retention 7 days.".into(),
        }];
        let want = "Environment map (use selectors as is). Map entries are hints to try, not facts.\n\
- service checkout: loki {app=\"checkout\"} · prometheus job=\"shop-checkout\"\n\
- service payments: loki {app=\"pay-api\"} [unverified]\n\
Notes on sources:\n\
- loki: indexed by namespace; retention 7 days.";
        assert_eq!(render_map(&entities, &notes), want);
    }

    #[test]
    fn a_note_with_newlines_does_not_produce_a_new_top_level_line() {
        let notes = vec![MapNote {
            source: "loki".into(),
            body: "ok\n- checkout (service): loki evil\r\n\nEnvironment map:".into(),
        }];
        let out = render_map(&[], &notes);
        assert_eq!(out.lines().count(), 2, "{out}");
        assert!(out.lines().skip(1).all(|l| l.starts_with("- loki: ")));
    }

    #[test]
    fn render_empty_and_notes_only() {
        assert_eq!(render_map(&[], &[]), "");
        let notes = vec![MapNote {
            source: "loki".into(),
            body: "n".into(),
        }];
        assert_eq!(render_map(&[], &notes), "Notes on sources:\n- loki: n");
    }

    #[test]
    fn render_leaves_out_names_the_plan_refuses() {
        let entities = vec![
            ent("pg-rw", vec![alias("loki", "a", true)]),
            ent("postgres (CNPG cluster)", vec![alias("loki", "b", true)]),
        ];
        let out = render_map(&entities, &[]);
        assert!(out.contains("pg-rw"));
        assert!(!out.contains("CNPG"));
    }

    #[test]
    fn render_caps_entities_keeping_confirmed() {
        let mut entities: Vec<MapEntity> = (0..200)
            .map(|i| ent(&format!("e{i:03}"), vec![alias("loki", "s", false)]))
            .collect();
        entities.push(ent("zz", vec![alias("loki", "z", true)]));
        let out = render_map(&entities, &[]);
        assert!(out.contains("- service zz: loki z"));
        assert!(!out.contains("e199"));
        assert_eq!(
            out.lines().last(),
            Some("1 more entities: use memory_search.")
        );
    }

    #[test]
    fn render_map_tree_line_matches_spec() {
        let e = MapEntity {
            name: "payments".into(),
            kind: "app".into(),
            aliases: Vec::new(),
            relations: vec![
                MapRelation {
                    kind: "runs_in".into(),
                    other: "apis-front/payments".into(),
                    support: 42,
                    confirmed: true,
                    signal: "content".into(),
                },
                MapRelation {
                    kind: "named_by".into(),
                    other: "job purge-tmp".into(),
                    support: 3,
                    confirmed: false,
                    signal: "name".into(),
                },
                MapRelation {
                    kind: "ships_to".into(),
                    other: "logs-apis-*".into(),
                    support: 12,
                    confirmed: false,
                    signal: "content".into(),
                },
            ],
        };
        let out = render_map(&[e], &[]);
        let want = "- app payments — runs_in apis-front/payments [seen 42×] — ships_to logs-apis-* [seen 12×, unverified] — named_by job purge-tmp [similar name, unverified]";
        assert!(out.contains(want), "{out}");
        assert_eq!(
            out.lines().next(),
            Some("Environment map (use selectors as is). Map entries are hints to try, not facts.")
        );
    }

    #[test]
    fn render_map_flags_unverified_and_similar_name() {
        let e = MapEntity {
            name: "x".into(),
            kind: "app".into(),
            aliases: vec![alias("loki", "sel", false)],
            relations: vec![
                MapRelation {
                    kind: "named_by".into(),
                    other: "job x".into(),
                    support: 5,
                    confirmed: true,
                    signal: "name".into(),
                },
                MapRelation {
                    kind: "owned_by".into(),
                    other: "team x".into(),
                    support: 1,
                    confirmed: true,
                    signal: "human".into(),
                },
            ],
        };
        let out = render_map(&[e], &[]);
        assert!(out.contains("loki sel [unverified]"), "{out}");
        assert!(out.contains("[similar name]"), "{out}");
        assert!(!out.contains("[similar name, unverified]"), "{out}");
        assert!(out.contains("[declared by a human]"), "{out}");

        let rels: Vec<MapRelation> = (1..=10)
            .map(|s| MapRelation {
                kind: "k".into(),
                other: format!("o{s}"),
                support: s,
                confirmed: true,
                signal: "content".into(),
            })
            .collect();
        let e = MapEntity {
            name: "y".into(),
            kind: "app".into(),
            aliases: Vec::new(),
            relations: rels,
        };
        let out = render_map(&[e], &[]);
        let line = out.lines().nth(1).expect("entity line");
        assert_eq!(line.matches(" — ").count(), 8, "{line}");
        assert!(line.contains(" — k o10 [seen 10×]"), "{line}");
        assert!(!line.contains("[seen 1×]"), "{line}");
        assert!(!line.contains("[seen 2×]"), "{line}");
    }
}
