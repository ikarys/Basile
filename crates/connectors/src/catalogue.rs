//! Read-only REST connectors shipped with Basile. An entry is a declaration, not code: enabling
//! one creates an ordinary REST source with the operator's URL and secret.

use std::sync::LazyLock;

use crate::rest::RestApi;

/// One connector the platform admin can enable.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: Category,
    /// The read-only account the operator must create; the code's GET-only rule is the other half.
    pub account: String,
    /// A default URL; ArgoCD and Azure need the operator's own host or subscription.
    pub url: String,
    /// Azure entries ship with an empty tenant and client id, so this does not pass `check()` alone.
    pub rest: RestApi,
}

/// Groups the catalogue page; a new connector picks one, or adds a variant and its UI label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Alerting,
    Deployment,
    Cloud,
}

const YAML: [&str; 3] = [
    include_str!("../catalogue/opsgenie.yaml"),
    include_str!("../catalogue/argocd.yaml"),
    include_str!("../catalogue/azure.yaml"),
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
    use crate::rest::AuthScheme;

    #[test]
    fn every_entry_parses_and_passes_check() {
        for yaml in YAML {
            if let Err(e) = serde_norway::from_str::<Entry>(yaml) {
                panic!("catalogue entry does not parse: {e}");
            }
        }
        for entry in entries() {
            let mut rest = entry.rest.clone();
            if let AuthScheme::Azure { tenant, client_id } = &mut rest.auth {
                *tenant = "contoso.onmicrosoft.com".into();
                *client_id = "00000000-0000-0000-0000-000000000000".into();
            }
            rest.check()
                .unwrap_or_else(|e| panic!("catalogue entry {}: {e}", entry.id));
            assert!(crate::mcp::valid_id(&entry.id), "{}", entry.id);
        }
    }
}
