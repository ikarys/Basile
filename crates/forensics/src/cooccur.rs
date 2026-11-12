use crate::{cap, embedded_json, redact};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Input beyond this many characters is cut before parsing.
const RAW_MAX_CHARS: usize = 2_000_000;
/// Deepest JSON level read; deeper keys are ignored.
const MAX_DEPTH: usize = 32;
/// Most pairs returned.
const MAX_PAIRS: usize = 30;
/// Most distinct (role, value) identifiers read from one unit, bounding its pair count.
const MAX_IDS_PER_UNIT: usize = 16;
/// Same limit as `basile_domain::memory::SELECTOR_MAX_CHARS`; forensics does not depend on domain.
const VALUE_MAX_CHARS: usize = 512;

/// What an identifier found in a tool result designates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Cluster,
    Namespace,
    App,
    Job,
    Container,
    Instance,
    Index,
}

impl Role {
    /// Lowercase name used in rendered output and in memory selectors.
    pub const fn as_str(self) -> &'static str {
        match self {
            Role::Cluster => "cluster",
            Role::Namespace => "namespace",
            Role::App => "app",
            Role::Job => "job",
            Role::Container => "container",
            Role::Instance => "instance",
            Role::Index => "index",
        }
    }
}

/// Dotted-key suffixes that carry each role.
const ROLE_KEYS: [(Role, &[&str]); 7] = [
    (
        Role::Cluster,
        &[
            "cluster",
            "kubernetes.cluster.name",
            "orchestrator.cluster.name",
        ],
    ),
    (Role::Namespace, &["namespace", "kubernetes.namespace"]),
    (
        Role::App,
        &[
            "app",
            "service.name",
            "app.kubernetes.io/name",
            "kubernetes.labels.app",
        ],
    ),
    (Role::Job, &["job", "kubernetes.job.name", "cronjob"]),
    (
        Role::Container,
        &["container.name", "kubernetes.container.name"],
    ),
    (Role::Instance, &["instance", "host.name"]),
    (Role::Index, &["_index", "data_stream.dataset"]),
];

/// Two identifiers of different roles seen together in `count` result units; `a` sorts before `b`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    pub a: (Role, String),
    pub b: (Role, String),
    pub count: u32,
}

type Id = (Role, String);

fn role_of(path: &str) -> Option<Role> {
    ROLE_KEYS.iter().find_map(|(role, keys)| {
        keys.iter()
            .any(|k| path == *k || path.strip_suffix(k).is_some_and(|p| p.ends_with('.')))
            .then_some(*role)
    })
}

/// Record the identifiers of `v` into `ids`, descending through nested objects and arrays of
/// scalars; arrays holding objects are set aside in `children`, since each element is its own record.
fn gather<'a>(
    v: &'a Value,
    path: &str,
    depth: usize,
    ids: &mut BTreeSet<Id>,
    children: &mut Vec<&'a Value>,
) {
    if depth > MAX_DEPTH {
        return;
    }
    match v {
        Value::Object(map) => {
            for (k, child) in map {
                let p = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                gather(child, &p, depth + 1, ids, children);
            }
        }
        Value::Array(items) if items.iter().any(Value::is_object) => {
            children.extend(items.iter().filter(|c| c.is_object()));
        }
        Value::Array(items) => items
            .iter()
            .for_each(|c| gather(c, path, depth + 1, ids, children)),
        Value::String(s) if !s.is_empty() => {
            // The cap bounds the record's own identifiers only: children are still found.
            if let (Some(role), true) = (role_of(path), ids.len() < MAX_IDS_PER_UNIT) {
                ids.insert((role, cap(&redact(s), VALUE_MAX_CHARS).0));
            }
        }
        _ => {}
    }
}

/// Emit the innermost records under `v` into `units`. An object holding arrays of objects is not
/// a record itself: each element is, and inherits the identifiers of the objects enclosing it.
fn walk(v: &Value, depth: usize, inherited: &BTreeSet<Id>, units: &mut Vec<BTreeSet<Id>>) {
    if depth > MAX_DEPTH {
        return;
    }
    match v {
        Value::Array(items) => items
            .iter()
            .for_each(|c| walk(c, depth + 1, inherited, units)),
        Value::Object(_) => {
            let mut own = BTreeSet::new();
            let mut children = Vec::new();
            gather(v, "", depth, &mut own, &mut children);
            own.extend(inherited.iter().cloned());
            if children.is_empty() {
                units.push(own);
            } else {
                let down: BTreeSet<Id> = own.into_iter().take(MAX_IDS_PER_UNIT).collect();
                children
                    .into_iter()
                    .for_each(|c| walk(c, depth + 1, &down, units));
            }
        }
        _ => {}
    }
}

/// The JSON carried by the first text block of an MCP tool result (`content[0].text`).
fn mcp_payload(root: &Value) -> Option<Value> {
    embedded_json(root.get("content")?.get(0)?.get("text")?.as_str()?)
}

/// Identifier pairs that co-occur in the records of a tool result, most frequent first (at most
/// 30). Reads JSON, also inside a text field; plain text yields nothing. Values are redacted and
/// truncated; the input is capped and the nesting read is bounded.
pub fn cooccur(raw: &str) -> Vec<Pair> {
    let Some(root) = embedded_json(&cap(raw, RAW_MAX_CHARS).0) else {
        return Vec::new();
    };
    let root = mcp_payload(&root).unwrap_or(root);
    let mut counts: BTreeMap<(Id, Id), u32> = BTreeMap::new();
    let mut units = Vec::new();
    walk(&root, 0, &BTreeSet::new(), &mut units);
    for ids in units {
        let ids: Vec<_> = ids.into_iter().collect();
        for (i, a) in ids.iter().enumerate() {
            for b in &ids[i + 1..] {
                // ids are ordered by role first, so `a.0 <= b.0`
                if a.0 != b.0 {
                    *counts.entry((a.clone(), b.clone())).or_default() += 1;
                }
            }
        }
    }
    let mut pairs: Vec<Pair> = counts
        .into_iter()
        .map(|((a, b), count)| Pair { a, b, count })
        .collect();
    pairs.sort_by(|x, y| {
        y.count
            .cmp(&x.count)
            .then_with(|| (&x.a, &x.b).cmp(&(&y.a, &y.b)))
    });
    pairs.truncate(MAX_PAIRS);
    pairs
}

/// The pairs as a `[co-occurrences]` block, one `role=value <-> role=value (count)` line each;
/// empty when there are none.
pub fn render_cooccur(pairs: &[Pair]) -> String {
    if pairs.is_empty() {
        return String::new();
    }
    let lines = pairs.iter().map(|p| {
        format!(
            "{}={} <-> {}={} ({})",
            p.a.0.as_str(),
            p.a.1,
            p.b.0.as_str(),
            p.b.1,
            p.count
        )
    });
    format!("[co-occurrences]\n{}", lines.collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .expect("fixture")
    }

    fn pair(a: (Role, &str), b: (Role, &str), count: u32) -> Pair {
        Pair {
            a: (a.0, a.1.into()),
            b: (b.0, b.1.into()),
            count,
        }
    }

    #[test]
    fn elk_hits_yield_cluster_namespace_with_hit_count() {
        let pairs = cooccur(&fixture("elk_hits.json"));
        assert!(pairs.contains(&pair(
            (Role::Cluster, "apis-front"),
            (Role::Namespace, "payments"),
            2
        )));
        assert_eq!(pairs[0].count, 2);
        let text = render_cooccur(&pairs);
        assert!(text.starts_with("[co-occurrences]\n"));
        assert!(text.contains("cluster=apis-front <-> namespace=payments (2)"));
    }

    #[test]
    fn victoria_series_yield_job_instance() {
        let pairs = cooccur(&fixture("victoria_series.json"));
        assert_eq!(pairs.len(), 2);
        assert!(pairs.contains(&pair(
            (Role::Job, "node-exporter"),
            (Role::Instance, "10.0.0.1:9100"),
            1
        )));
    }

    #[test]
    fn alert_rule_labels_yield_job_pairs() {
        let pairs = cooccur(&fixture("alert_rules.json"));
        assert_eq!(
            pairs,
            vec![pair(
                (Role::Namespace, "payments"),
                (Role::Job, "checkout"),
                1
            )]
        );
    }

    #[test]
    fn records_of_one_group_do_not_merge() {
        let raw = r#"{"data":{"groups":[{"name":"g","rules":[
            {"labels":{"job":"a","namespace":"x"}},
            {"labels":{"job":"b","namespace":"y"}}]}]}}"#;
        let pairs = cooccur(raw);
        assert_eq!(pairs.len(), 2);
        assert!(pairs.contains(&pair((Role::Namespace, "x"), (Role::Job, "a"), 1)));
        assert!(pairs.contains(&pair((Role::Namespace, "y"), (Role::Job, "b"), 1)));
    }

    #[test]
    fn enclosing_identifiers_are_inherited_by_records() {
        let raw = r#"{"cluster":"c","items":[{"app":"a"},{"app":"b"}]}"#;
        assert_eq!(
            cooccur(raw),
            vec![
                pair((Role::Cluster, "c"), (Role::App, "a"), 1),
                pair((Role::Cluster, "c"), (Role::App, "b"), 1),
            ]
        );
    }

    #[test]
    fn a_full_parent_does_not_hide_child_records() {
        let apps: Vec<String> = (0..20).map(|i| format!("a{i:02}")).collect();
        let raw = format!(
            r#"{{"app":{apps:?},"items":[
                {{"cluster":"k1","namespace":"n1"}},{{"cluster":"k2","namespace":"n2"}}]}}"#
        );
        let pairs = cooccur(&raw);
        assert!(pairs.contains(&pair((Role::Cluster, "k1"), (Role::Namespace, "n1"), 1)));
        assert!(pairs.contains(&pair((Role::Cluster, "k2"), (Role::Namespace, "n2"), 1)));
        assert!(pairs.iter().all(|p| p.count == 1));
    }

    #[test]
    fn scalar_arrays_do_not_split_a_record() {
        let pairs = cooccur(r#"{"tags":["a"],"cluster":"x","namespace":"y"}"#);
        assert_eq!(
            pairs,
            vec![pair((Role::Cluster, "x"), (Role::Namespace, "y"), 1)]
        );
    }

    #[test]
    fn mcp_embedded_json_matches_unwrapped() {
        let wrapped = cooccur(&fixture("mcp_embedded.json"));
        assert!(!wrapped.is_empty());
        assert_eq!(wrapped, cooccur(&fixture("elk_hits.json")));
    }

    #[test]
    fn plain_text_yields_nothing() {
        assert_eq!(cooccur("cluster=a namespace=b"), vec![]);
        assert_eq!(render_cooccur(&[]), "");
    }

    fn nested(depth: usize, leaf: &str) -> String {
        format!("{}{leaf}{}", r#"{"a":"#.repeat(depth), "}".repeat(depth))
    }

    #[test]
    fn deep_nesting_is_ignored() {
        let leaf = r#"{"cluster":"x","namespace":"y"}"#;
        assert_eq!(cooccur(&nested(200, leaf)), vec![]); // beyond the parser's own limit
        assert_eq!(cooccur(&nested(100, leaf)), vec![]); // parses, but beyond MAX_DEPTH
        assert_eq!(cooccur(&nested(5, leaf)).len(), 1);
    }

    #[test]
    fn oversized_input_is_cut_before_parsing() {
        // Valid only if read to the end: the closing bracket lies past the 2 MB cap.
        let raw = format!(
            r#"[{{"cluster":"x","namespace":"y","pad":"{}"}}]"#,
            "p".repeat(3_000_000)
        );
        assert_eq!(cooccur(&raw), vec![]);
    }

    #[test]
    fn long_values_are_truncated() {
        let raw = format!(r#"{{"cluster":"{}","namespace":"y"}}"#, "c".repeat(10_000));
        assert_eq!(cooccur(&raw)[0].a.1.chars().count(), VALUE_MAX_CHARS);
    }

    #[test]
    fn secrets_in_values_are_redacted() {
        let raw = r#"{"cluster":"password=hunter2","namespace":"y"}"#;
        let pairs = cooccur(raw);
        assert!(!pairs.is_empty());
        assert!(!render_cooccur(&pairs).contains("hunter2"));
    }

    #[test]
    fn never_more_than_thirty_pairs() {
        let units: Vec<String> = (0..100)
            .map(|i| format!(r#"{{"cluster":"c{i}","namespace":"n{i}","app":"a{i}"}}"#))
            .collect();
        assert_eq!(cooccur(&format!("[{}]", units.join(","))).len(), MAX_PAIRS);
    }
}
