//! Runtime configuration loaded from environment variables.

use alert_sleuth_domain::{Role, RoleMapping};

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
    /// LLM gateway (`LLM_BASE_URL`, `LLM_API_KEY`, `LLM_MODEL`, `LLM_MAX_TOKENS`, `LLM_TIMEOUT_SECS`); AI features are off when unset.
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
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Load configuration from a lookup function, preserving the environment-based behaviour.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> anyhow::Result<Config> {
        let database_url =
            get("DATABASE_URL").ok_or_else(|| anyhow::anyhow!("DATABASE_URL is required"))?;
        let bind_addr = get("BIND_ADDR").unwrap_or_else(|| "0.0.0.0:8080".to_string());
        let public_url = get("PUBLIC_URL")
            .ok_or_else(|| anyhow::anyhow!("PUBLIC_URL is required"))?
            .trim_end_matches('/')
            .to_string();

        let session_ttl_hours: i64 = get("SESSION_TTL_HOURS")
            .unwrap_or_else(|| "8".to_string())
            .parse()
            .map_err(|e| anyhow::anyhow!("SESSION_TTL_HOURS must be an integer: {e}"))?;

        let cookie_secure = public_url.starts_with("https://");

        let oidc = match get("OIDC_ISSUER_URL") {
            Some(issuer_url) if !issuer_url.trim().is_empty() => {
                let client_id = get("OIDC_CLIENT_ID").ok_or_else(|| {
                    anyhow::anyhow!("OIDC_CLIENT_ID is required when OIDC is configured")
                })?;
                let client_secret = get("OIDC_CLIENT_SECRET").filter(|secret| !secret.is_empty());
                let scopes = get("OIDC_SCOPES")
                    .unwrap_or_else(|| "openid email profile".to_string())
                    .split_whitespace()
                    .map(|scope| scope.to_string())
                    .collect();
                let groups_claim = get("OIDC_GROUPS_CLAIM").unwrap_or_else(|| "groups".to_string());

                Some(OidcConfig {
                    issuer_url,
                    client_id,
                    client_secret,
                    scopes,
                    groups_claim,
                })
            }
            _ => None,
        };

        let default_role = get("DEFAULT_ROLE")
            .filter(|role| !role.trim().is_empty())
            .map(|role| {
                Role::parse(role.trim()).ok_or_else(|| {
                    anyhow::anyhow!("DEFAULT_ROLE must be viewer, operator, or admin")
                })
            })
            .transpose()?;

        let role_mapping = RoleMapping {
            admin_groups: parse_comma_list(&get("ROLE_ADMIN_GROUPS").unwrap_or_default()),
            operator_groups: parse_comma_list(&get("ROLE_OPERATOR_GROUPS").unwrap_or_default()),
            viewer_groups: parse_comma_list(&get("ROLE_VIEWER_GROUPS").unwrap_or_default()),
            default_role,
        };

        let llm = match non_empty_var(&get, "LLM_BASE_URL") {
            Some(base_url) => {
                let base_url = base_url.trim_end_matches('/').to_string();
                let model = non_empty_var(&get, "LLM_MODEL").ok_or_else(|| {
                    anyhow::anyhow!("LLM_MODEL is required when LLM_BASE_URL is set")
                })?;
                let api_key = non_empty_var(&get, "LLM_API_KEY");
                let max_tokens: u32 = get("LLM_MAX_TOKENS")
                    .unwrap_or_else(|| "4096".to_string())
                    .parse()
                    .map_err(|e| anyhow::anyhow!("LLM_MAX_TOKENS must be an integer: {e}"))?;
                let timeout_secs: u64 = get("LLM_TIMEOUT_SECS")
                    .unwrap_or_else(|| "120".to_string())
                    .parse()
                    .ok()
                    .filter(|secs| (1..=600).contains(secs))
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "LLM_TIMEOUT_SECS must be a number of seconds from 1 to 600"
                        )
                    })?;

                Some(alert_sleuth_connectors::llm::LlmConfig {
                    base_url,
                    api_key,
                    model,
                    max_tokens,
                    timeout: std::time::Duration::from_secs(timeout_secs),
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
            tools_file: non_empty_var(&get, "TOOLS_FILE"),
            web_dir: non_empty_var(&get, "WEB_DIR"),
            llm,
            mcp_file: non_empty_var(&get, "MCP_FILE"),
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

fn non_empty_var<F: Fn(&str) -> Option<String>>(get: &F, name: &str) -> Option<String> {
    get(name).filter(|value| !value.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn missing_database_url_errors() {
        let result = Config::from_lookup(lookup(&[("PUBLIC_URL", "http://localhost")]));
        let err = result.expect_err("database url is required");
        assert_eq!(err.to_string(), "DATABASE_URL is required");
    }

    #[test]
    fn missing_public_url_errors() {
        let result = Config::from_lookup(lookup(&[("DATABASE_URL", "postgres://test")]));
        let err = result.expect_err("public url is required");
        assert_eq!(err.to_string(), "PUBLIC_URL is required");
    }

    #[test]
    fn public_url_trailing_slash_trimmed_and_https_sets_secure_cookie() {
        let config = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://test"),
            ("PUBLIC_URL", "https://example.com/"),
        ]))
        .expect("config loads");

        assert_eq!(config.public_url, "https://example.com");
        assert!(config.cookie_secure);
    }

    #[test]
    fn http_public_url_does_not_set_secure_cookie() {
        let config = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://test"),
            ("PUBLIC_URL", "http://localhost"),
        ]))
        .expect("config loads");

        assert_eq!(config.public_url, "http://localhost");
        assert!(!config.cookie_secure);
    }

    #[test]
    fn defaults_when_optional_unset() {
        let config = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://test"),
            ("PUBLIC_URL", "http://localhost"),
        ]))
        .expect("config loads");

        assert_eq!(config.bind_addr, "0.0.0.0:8080");
        assert_eq!(config.session_ttl, chrono::Duration::hours(8));
        assert!(config.oidc.is_none());
        assert!(config.llm.is_none());
        assert!(config.tools_file.is_none());
        assert!(config.web_dir.is_none());
        assert!(config.mcp_file.is_none());
        assert!(config.role_mapping.default_role.is_none());
        assert!(config.role_mapping.admin_groups.is_empty());
        assert!(config.role_mapping.operator_groups.is_empty());
        assert!(config.role_mapping.viewer_groups.is_empty());
    }

    #[test]
    fn invalid_session_ttl_errors() {
        let result = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://test"),
            ("PUBLIC_URL", "http://localhost"),
            ("SESSION_TTL_HOURS", "not-a-number"),
        ]));
        let err = result.expect_err("invalid ttl is rejected");
        assert!(
            err.to_string()
                .starts_with("SESSION_TTL_HOURS must be an integer")
        );
    }

    #[test]
    fn oidc_requires_client_id() {
        let result = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://test"),
            ("PUBLIC_URL", "http://localhost"),
            ("OIDC_ISSUER_URL", "https://issuer.example"),
        ]));
        let err = result.expect_err("oidc client id is required");
        assert_eq!(
            err.to_string(),
            "OIDC_CLIENT_ID is required when OIDC is configured"
        );
    }

    #[test]
    fn oidc_empty_secret_is_none_and_scopes_default() {
        let config = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://test"),
            ("PUBLIC_URL", "http://localhost"),
            ("OIDC_ISSUER_URL", "https://issuer.example"),
            ("OIDC_CLIENT_ID", "client"),
            ("OIDC_CLIENT_SECRET", ""),
        ]))
        .expect("config loads");

        let oidc = config.oidc.expect("oidc is configured");
        assert_eq!(oidc.issuer_url, "https://issuer.example");
        assert_eq!(oidc.client_id, "client");
        assert_eq!(oidc.client_secret, None);
        assert_eq!(oidc.scopes, vec!["openid", "email", "profile"]);
        assert_eq!(oidc.groups_claim, "groups");
    }

    #[test]
    fn oidc_blank_issuer_means_no_oidc() {
        let config = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://test"),
            ("PUBLIC_URL", "http://localhost"),
            ("OIDC_ISSUER_URL", "   "),
        ]))
        .expect("config loads");

        assert!(config.oidc.is_none());
    }

    #[test]
    fn invalid_default_role_errors() {
        let result = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://test"),
            ("PUBLIC_URL", "http://localhost"),
            ("DEFAULT_ROLE", "superuser"),
        ]));
        let err = result.expect_err("invalid default role is rejected");
        assert_eq!(
            err.to_string(),
            "DEFAULT_ROLE must be viewer, operator, or admin"
        );
    }

    #[test]
    fn role_groups_are_trimmed_and_empty_items_dropped() {
        let config = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://test"),
            ("PUBLIC_URL", "http://localhost"),
            ("ROLE_ADMIN_GROUPS", " admin , , ops "),
            ("ROLE_OPERATOR_GROUPS", "ops"),
            ("ROLE_VIEWER_GROUPS", "view"),
        ]))
        .expect("config loads");

        assert_eq!(
            config.role_mapping.admin_groups,
            vec!["admin".to_string(), "ops".to_string()]
        );
        assert_eq!(config.role_mapping.operator_groups, vec!["ops".to_string()]);
        assert_eq!(config.role_mapping.viewer_groups, vec!["view".to_string()]);
    }

    #[test]
    fn llm_requires_model() {
        let result = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://test"),
            ("PUBLIC_URL", "http://localhost"),
            ("LLM_BASE_URL", "https://llm.example"),
        ]));
        let err = result.expect_err("llm model is required");
        assert_eq!(
            err.to_string(),
            "LLM_MODEL is required when LLM_BASE_URL is set"
        );
    }

    #[test]
    fn llm_base_url_trailing_slash_trimmed_and_max_tokens_default() {
        let config = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://test"),
            ("PUBLIC_URL", "http://localhost"),
            ("LLM_BASE_URL", "https://llm.example/"),
            ("LLM_MODEL", "model"),
        ]))
        .expect("config loads");

        let llm = config.llm.expect("llm is configured");
        assert_eq!(llm.base_url, "https://llm.example");
        assert_eq!(llm.model, "model");
        assert_eq!(llm.api_key, None);
        assert_eq!(llm.max_tokens, 4096);
    }

    #[test]
    fn invalid_llm_max_tokens_errors() {
        let result = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://test"),
            ("PUBLIC_URL", "http://localhost"),
            ("LLM_BASE_URL", "https://llm.example"),
            ("LLM_MODEL", "model"),
            ("LLM_MAX_TOKENS", "abc"),
        ]));
        let err = result.expect_err("invalid max tokens is rejected");
        assert!(
            err.to_string()
                .starts_with("LLM_MAX_TOKENS must be an integer")
        );
    }

    #[test]
    fn llm_timeout_default_and_bounds() {
        let with_timeout = |value: Option<&str>| {
            let mut vars = vec![
                ("DATABASE_URL", "postgres://test"),
                ("PUBLIC_URL", "http://localhost"),
                ("LLM_BASE_URL", "https://llm.example"),
                ("LLM_MODEL", "model"),
            ];
            vars.extend(value.map(|value| ("LLM_TIMEOUT_SECS", value)));
            Config::from_lookup(lookup(&vars))
        };

        let timeout = |value| {
            with_timeout(value)
                .expect("config loads")
                .llm
                .expect("llm is configured")
                .timeout
        };
        assert_eq!(timeout(None), std::time::Duration::from_secs(120));
        assert_eq!(timeout(Some("30")), std::time::Duration::from_secs(30));

        for value in ["0", "601", "abc"] {
            let err = with_timeout(Some(value)).expect_err("out-of-range timeout is rejected");
            assert!(err.to_string().contains("LLM_TIMEOUT_SECS"), "{value}");
        }
    }

    #[test]
    fn oidc_debug_redacts_client_secret() {
        let config = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://test"),
            ("PUBLIC_URL", "http://localhost"),
            ("OIDC_ISSUER_URL", "https://issuer.example"),
            ("OIDC_CLIENT_ID", "client"),
            ("OIDC_CLIENT_SECRET", "s3cr3t"),
        ]))
        .expect("config loads");

        let debug = format!("{:?}", config.oidc.expect("oidc is configured"));
        assert!(!debug.contains("s3cr3t"));
        assert!(debug.contains("<redacted>"));
    }
}
