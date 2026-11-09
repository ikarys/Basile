//! Runtime configuration loaded from environment variables.

use alert_sleuth_domain::{Role, RoleMapping};
use std::env;

/// Server configuration.
#[derive(Clone, Debug)]
pub struct Config {
    pub database_url: String,
    pub bind_addr: String,
    pub public_url: String,
    pub session_ttl: chrono::Duration,
    pub cookie_secure: bool,
    pub oidc: Option<OidcConfig>,
    pub role_mapping: RoleMapping,
    /// Path to the external tools file (`TOOLS_FILE`); no external tools when unset.
    pub tools_file: Option<String>,
    /// Directory holding the built web UI (`WEB_DIR`); the UI is not served when unset.
    pub web_dir: Option<String>,
    /// LLM gateway (`LLM_BASE_URL`, `LLM_API_KEY`, `LLM_MODEL`, `LLM_MAX_TOKENS`); AI features are off when unset.
    pub llm: Option<alert_sleuth_connectors::llm::LlmConfig>,
    /// Path to the MCP servers file (`MCP_FILE`); no MCP servers when unset.
    pub mcp_file: Option<String>,
}

/// OIDC provider configuration.
#[derive(Clone)]
pub struct OidcConfig {
    pub issuer_url: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub scopes: Vec<String>,
    pub groups_claim: String,
}

impl std::fmt::Debug for OidcConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OidcConfig")
            .field("issuer_url", &self.issuer_url)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("scopes", &self.scopes)
            .field("groups_claim", &self.groups_claim)
            .finish()
    }
}

impl Config {
    /// Load configuration from environment variables.
    pub fn from_env() -> anyhow::Result<Config> {
        let database_url =
            env::var("DATABASE_URL").map_err(|_| anyhow::anyhow!("DATABASE_URL is required"))?;
        let bind_addr = env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".to_string());
        let public_url = env::var("PUBLIC_URL")
            .map_err(|_| anyhow::anyhow!("PUBLIC_URL is required"))?
            .trim_end_matches('/')
            .to_string();

        let session_ttl_hours: i64 = env::var("SESSION_TTL_HOURS")
            .unwrap_or_else(|_| "8".to_string())
            .parse()
            .map_err(|e| anyhow::anyhow!("SESSION_TTL_HOURS must be an integer: {e}"))?;

        let cookie_secure = public_url.starts_with("https://");

        let oidc = match env::var("OIDC_ISSUER_URL") {
            Ok(issuer_url) if !issuer_url.trim().is_empty() => {
                let client_id = env::var("OIDC_CLIENT_ID").map_err(|_| {
                    anyhow::anyhow!("OIDC_CLIENT_ID is required when OIDC is configured")
                })?;
                let client_secret = env::var("OIDC_CLIENT_SECRET")
                    .ok()
                    .filter(|secret| !secret.is_empty());
                let scopes = env::var("OIDC_SCOPES")
                    .unwrap_or_else(|_| "openid email profile".to_string())
                    .split_whitespace()
                    .map(|scope| scope.to_string())
                    .collect();
                let groups_claim =
                    env::var("OIDC_GROUPS_CLAIM").unwrap_or_else(|_| "groups".to_string());

                Some(OidcConfig {
                    issuer_url,
                    client_id,
                    client_secret,
                    scopes,
                    groups_claim,
                })
            }
            Ok(_) => None,
            Err(_) => None,
        };

        let default_role = env::var("DEFAULT_ROLE")
            .ok()
            .filter(|role| !role.trim().is_empty())
            .map(|role| {
                Role::parse(role.trim()).ok_or_else(|| {
                    anyhow::anyhow!("DEFAULT_ROLE must be viewer, operator, or admin")
                })
            })
            .transpose()?;

        let role_mapping = RoleMapping {
            admin_groups: parse_comma_list(&env::var("ROLE_ADMIN_GROUPS").unwrap_or_default()),
            operator_groups: parse_comma_list(
                &env::var("ROLE_OPERATOR_GROUPS").unwrap_or_default(),
            ),
            viewer_groups: parse_comma_list(&env::var("ROLE_VIEWER_GROUPS").unwrap_or_default()),
            default_role,
        };

        let llm = match non_empty_var("LLM_BASE_URL") {
            Some(base_url) => {
                let base_url = base_url.trim_end_matches('/').to_string();
                let model = non_empty_var("LLM_MODEL").ok_or_else(|| {
                    anyhow::anyhow!("LLM_MODEL is required when LLM_BASE_URL is set")
                })?;
                let api_key = non_empty_var("LLM_API_KEY");
                let max_tokens: u32 = env::var("LLM_MAX_TOKENS")
                    .unwrap_or_else(|_| "4096".to_string())
                    .parse()
                    .map_err(|e| anyhow::anyhow!("LLM_MAX_TOKENS must be an integer: {e}"))?;

                Some(alert_sleuth_connectors::llm::LlmConfig {
                    base_url,
                    api_key,
                    model,
                    max_tokens,
                })
            }
            None => None,
        };

        Ok(Config {
            database_url,
            bind_addr,
            public_url,
            session_ttl: chrono::Duration::hours(session_ttl_hours),
            cookie_secure,
            oidc,
            role_mapping,
            tools_file: non_empty_var("TOOLS_FILE"),
            web_dir: non_empty_var("WEB_DIR"),
            llm,
            mcp_file: non_empty_var("MCP_FILE"),
        })
    }
}

fn parse_comma_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .collect()
}

fn non_empty_var(name: &str) -> Option<String> {
    env::var(name).ok().filter(|value| !value.trim().is_empty())
}
