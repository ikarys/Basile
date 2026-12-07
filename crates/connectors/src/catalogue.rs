//! MCP connectors shipped with Basile. An entry is a declaration, not code: enabling
//! one creates an ordinary MCP source with the operator's URL and header values.

use std::sync::LazyLock;

/// One connector the platform admin can enable.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: Category,
    pub url: String,
    #[serde(default)]
    pub headers: Vec<HeaderField>,
    /// The server authenticates with OAuth: the admin connects it after adding it.
    #[serde(default)]
    pub oauth: bool,
}

/// A header the operator supplies a value for; `prefix` (for example `Bearer `) is prepended
/// by the UI to the value.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct HeaderField {
    pub name: String,
    pub label: String,
    #[serde(default)]
    pub prefix: String,
    /// The server works without it (it holds its own credentials); the UI sends it only when filled.
    #[serde(default)]
    pub optional: bool,
}

/// Groups the catalogue page; a new connector picks one, or adds a variant and its UI label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Observability,
    Kubernetes,
    Deployment,
    Cloud,
    Alerting,
    Code,
    Docs,
}

const YAML: [&str; 9] = [
    include_str!("../catalogue/grafana.yaml"),
    include_str!("../catalogue/victorialogs.yaml"),
    include_str!("../catalogue/victoriametrics.yaml"),
    include_str!("../catalogue/kubernetes.yaml"),
    include_str!("../catalogue/argocd.yaml"),
    include_str!("../catalogue/azure.yaml"),
    include_str!("../catalogue/opsgenie.yaml"),
    include_str!("../catalogue/gitlab.yaml"),
    include_str!("../catalogue/confluence.yaml"),
];

static ENTRIES: LazyLock<Vec<Entry>> = LazyLock::new(|| {
    YAML.iter()
        .filter_map(|yaml| serde_norway::from_str(yaml).ok())
        .collect()
});

/// The catalogue, parsed once; an entry that fails to parse is a bug caught by tests.
pub fn entries() -> &'static [Entry] {
    &ENTRIES
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entry_parses_and_passes_check() {
        let mut ids: Vec<String> = Vec::new();
        for yaml in YAML {
            if let Err(e) = serde_norway::from_str::<Entry>(yaml) {
                panic!("catalogue entry does not parse: {e}");
            }
        }
        assert_eq!(entries().len(), 9);
        for entry in entries() {
            assert!(crate::mcp::valid_id(&entry.id), "{}", entry.id);
            assert!(!ids.contains(&entry.id), "duplicate id {}", entry.id);
            ids.push(entry.id.clone());
            for field in &entry.headers {
                let header = basile_domain::headers::Header {
                    name: field.name.clone(),
                    value: "x".to_string(),
                };
                basile_domain::headers::check(&[header])
                    .unwrap_or_else(|e| panic!("catalogue entry {}: {e}", entry.id));
            }
        }
    }
}
