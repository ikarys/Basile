use alert_sleuth_domain::policy::{Action, Scope, can};
use alert_sleuth_domain::{Principal, TeamRole};
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::time::Duration;

/// A tool exposed to the portal.
#[derive(Clone, Debug)]
pub struct ExternalTool {
    pub id: String,
    pub name: String,
    pub description: String,
    pub url: String,
    pub health_url: Option<String>,
    pub required_role: TeamRole,
}

/// In-memory registry of external tools.
#[derive(Clone, Debug)]
pub struct Registry {
    tools: Vec<ExternalTool>,
    client: reqwest::Client,
}

/// Health state for an external tool.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Health {
    Up,
    Down,
    Unknown,
}

/// Serializable tool state for the portal.
#[derive(Serialize)]
pub struct ToolStatus {
    pub id: String,
    pub name: String,
    pub description: String,
    pub url: String,
    pub health: Health,
    pub latency_ms: Option<u64>,
}

impl Registry {
    /// Create a registry from already-validated tools.
    pub fn new(tools: Vec<ExternalTool>) -> anyhow::Result<Registry> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;

        Ok(Self { tools, client })
    }

    /// Parse and validate a YAML tool registry.
    pub fn from_yaml(text: &str) -> anyhow::Result<Registry> {
        let raw: RawTools = serde_norway::from_str(text)?;

        let mut tools = Vec::with_capacity(raw.tools.len());
        let mut seen = HashSet::new();

        for tool in raw.tools {
            if tool.id.is_empty() {
                anyhow::bail!("tool '': id must not be empty");
            }

            if !is_valid_id(&tool.id) {
                anyhow::bail!("tool {}: id must match [a-z0-9-]+", tool.id);
            }

            if !seen.insert(tool.id.clone()) {
                anyhow::bail!("tool {}: duplicate id", tool.id);
            }

            if tool.name.is_empty() {
                anyhow::bail!("tool {}: name must not be empty", tool.id);
            }

            if !is_http_url(&tool.url) {
                anyhow::bail!("tool {}: url must start with http:// or https://", tool.id);
            }

            if let Some(health_url) = &tool.health_url
                && !is_http_url(health_url)
            {
                anyhow::bail!(
                    "tool {}: health_url must start with http:// or https://",
                    tool.id
                );
            }

            let required_role = TeamRole::parse(&tool.required_role).ok_or_else(|| {
                anyhow::anyhow!(
                    "tool {}: invalid required_role '{}'",
                    tool.id,
                    tool.required_role
                )
            })?;

            // Disabled tools are still validated, so switching one on cannot break startup.
            if !tool.enabled {
                continue;
            }

            tools.push(ExternalTool {
                id: tool.id,
                name: tool.name,
                description: tool.description,
                url: tool.url,
                health_url: tool.health_url,
                required_role,
            });
        }

        Self::new(tools)
    }

    /// Load a registry from an optional YAML file path.
    pub fn load(path: Option<&str>) -> anyhow::Result<Registry> {
        match path {
            None => Self::new(Vec::new()),
            Some(path) => {
                let text = std::fs::read_to_string(path)
                    .with_context(|| format!("failed to read tools file {path}"))?;
                Self::from_yaml(&text)
            }
        }
    }

    /// Return visible tool statuses for a principal, checking health concurrently.
    pub async fn statuses(&self, principal: &Principal) -> Vec<ToolStatus> {
        let visible: Vec<&ExternalTool> = self
            .tools
            .iter()
            .filter(|tool| visible_to(principal, tool.required_role))
            .collect();

        // ponytail: every page load pings every tool; add a short cache if tools or users grow.
        let checks: Vec<_> = visible
            .into_iter()
            .map(|tool| tokio::spawn(check(self.client.clone(), tool.clone())))
            .collect();

        let mut statuses = Vec::with_capacity(checks.len());
        for check in checks {
            if let Ok(status) = check.await {
                statuses.push(status);
            }
        }
        statuses
    }
}

/// A card is visible to a platform admin, or to someone whose role in some team reaches the
/// tool's required role; both questions go through the policy.
fn visible_to(principal: &Principal, required: TeamRole) -> bool {
    let action = match required {
        TeamRole::Viewer => Action::ViewTeam,
        TeamRole::Operator => Action::RunTool,
        TeamRole::TeamAdmin => Action::ManageTeamTools,
    };
    can(principal, Action::ManagePlatform, Scope::Platform)
        || principal
            .access
            .memberships
            .iter()
            .any(|m| can(principal, action, Scope::Team(m.team_id)))
}

async fn check(client: reqwest::Client, tool: ExternalTool) -> ToolStatus {
    let (health, latency_ms) = match &tool.health_url {
        None => (Health::Unknown, None),
        Some(health_url) => {
            let started = std::time::Instant::now();
            match client.get(health_url).send().await {
                Ok(response) if response.status().is_success() => (
                    Health::Up,
                    Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)),
                ),
                Ok(response) => {
                    tracing::debug!(tool = %tool.id, status = %response.status(), "health check failed");
                    (Health::Down, None)
                }
                Err(error) => {
                    tracing::debug!(tool = %tool.id, error = %error, "health check failed");
                    (Health::Down, None)
                }
            }
        }
    };

    ToolStatus {
        id: tool.id,
        name: tool.name,
        description: tool.description,
        url: tool.url,
        health,
        latency_ms,
    }
}

#[derive(Deserialize)]
struct RawTools {
    #[serde(default)]
    tools: Vec<RawTool>,
}

#[derive(Deserialize)]
struct RawTool {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    health_url: Option<String>,
    #[serde(default = "default_required_role")]
    required_role: String,
    #[serde(default = "default_enabled")]
    enabled: bool,
}

fn default_enabled() -> bool {
    true
}

fn default_required_role() -> String {
    "viewer".to_string()
}

fn is_valid_id(id: &str) -> bool {
    id.chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn is_http_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_yaml_parses_with_defaults() {
        let registry = Registry::from_yaml(
            "tools:
  - id: grafana
    name: Grafana
    url: https://grafana.example.com
",
        )
        .expect("parse yaml");

        assert_eq!(registry.tools.len(), 1);

        let tool = &registry.tools[0];
        assert_eq!(tool.id, "grafana");
        assert_eq!(tool.name, "Grafana");
        assert_eq!(tool.description, "");
        assert_eq!(tool.url, "https://grafana.example.com");
        assert_eq!(tool.health_url, None);
        assert_eq!(tool.required_role, TeamRole::Viewer);
    }

    #[test]
    fn disabled_tool_is_validated_then_hidden() {
        let text = "tools:
  - id: loki
    name: Loki
    url: https://loki.example.com
    enabled: false
  - id: grafana
    name: Grafana
    url: https://grafana.example.com
";
        let registry = Registry::from_yaml(text).expect("parse yaml");
        assert_eq!(registry.tools.len(), 1);
        assert_eq!(registry.tools[0].id, "grafana");

        let broken = "tools:
  - id: loki
    name: Loki
    url: ftp://loki.example.com
    enabled: false
";
        assert!(Registry::from_yaml(broken).is_err());
    }

    #[test]
    fn duplicate_id_rejected() {
        let text = "tools:
  - id: a
    name: A
    url: https://a.example.com
  - id: a
    name: B
    url: https://b.example.com
";

        let error = Registry::from_yaml(text).expect_err("duplicate id");
        assert!(error.to_string().contains("duplicate id"));
    }

    #[test]
    fn bad_role_rejected() {
        let text = "tools:
  - id: a
    name: A
    url: https://a.example.com
    required_role: superuser
";

        let error = Registry::from_yaml(text).expect_err("bad role");
        assert!(error.to_string().contains("invalid required_role"));
    }

    #[test]
    fn ftp_url_rejected() {
        let text = "tools:
  - id: a
    name: A
    url: ftp://a.example.com
";

        let error = Registry::from_yaml(text).expect_err("ftp url");
        assert!(error.to_string().contains("url must start with"));
    }

    #[test]
    fn uppercase_id_rejected() {
        let text = "tools:
  - id: A
    name: A
    url: https://a.example.com
";

        let error = Registry::from_yaml(text).expect_err("uppercase id");
        assert!(error.to_string().contains("id must match"));
    }
}
