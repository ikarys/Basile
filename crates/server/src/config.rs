//! Runtime configuration loaded from environment variables.

/// Server configuration.
#[derive(Clone, Debug)]
pub struct Config {
    pub database_url: String,
    pub bind_addr: String,
    /// Address of the Prometheus `/metrics` listener (`METRICS_ADDR`); no metrics when unset.
    pub metrics_addr: Option<String>,
    pub public_url: String,
    pub session_ttl: time::Duration,
    pub cookie_secure: bool,
    pub oidc: Option<OidcConfig>,
    /// IdP groups (`PLATFORM_ADMIN_GROUPS`) whose members become platform admins.
    pub platform_admin_groups: Vec<String>,
    /// Enabled sign-in methods (`AUTH_SOURCES`).
    pub auth_sources: AuthSources,
    /// Request header carrying the real client address (`CLIENT_IP_HEADER`), trusted only when set.
    pub client_ip_header: Option<String>,
    /// Turn off write and destructive MCP tools when set (`READ_ONLY_MODE`); administrators can still change settings.
    pub read_only_mode: bool,
    /// Path to the external tools file (`TOOLS_FILE`); no external tools when unset.
    pub tools_file: Option<String>,
    /// Directory holding the built web UI (`WEB_DIR`); the UI is not served when unset.
    pub web_dir: Option<String>,
    /// LLM gateway from the environment (`LLM_BASE_URL`, `LLM_API_KEY`, `LLM_MODEL`); when set it
    /// wins over the connection stored from the UI. AI features are off when neither exists.
    pub llm: Option<basile_connectors::llm::LlmConfig>,
    /// Tuning of the gateway client (`LLM_MAX_TOKENS`, `LLM_TIMEOUT_SECS`,
    /// `LLM_PLAN_REASONING_EFFORT`); applies to the environment and the stored connection alike.
    pub llm_tuning: LlmTuning,
    /// Path to the MCP servers file (`MCP_FILE`); no MCP servers when unset.
    pub mcp_file: Option<String>,
    /// Key sealing the API keys of database MCP servers (`SECRETS_KEY`, 32 bytes base64); without
    /// it, servers that need a key cannot be saved.
    pub secrets: Option<basile_store::secret_box::SecretBox>,
    /// Detective workers in this process (`AGENT_WORKERS`, default 2); 0 serves HTTP only.
    pub agent_workers: usize,
}

/// Client settings shared by every way of configuring the gateway.
#[derive(Clone, Debug)]
pub struct LlmTuning {
    pub max_tokens: u32,
    pub timeout: std::time::Duration,
    pub plan_effort: Option<basile_connectors::llm::ReasoningEffort>,
}

impl Default for LlmTuning {
    fn default() -> Self {
        Self {
            max_tokens: 16_384,
            timeout: std::time::Duration::from_secs(300),
            plan_effort: None,
        }
    }
}

impl LlmTuning {
    fn parse(get: &impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let max_tokens: u32 = get("LLM_MAX_TOKENS")
            .unwrap_or_else(|| "16384".to_string())
            .parse()
            .map_err(|e| anyhow::anyhow!("LLM_MAX_TOKENS must be an integer: {e}"))?;
        let timeout_secs: u64 = get("LLM_TIMEOUT_SECS")
            .unwrap_or_else(|| "300".to_string())
            .parse()
            .ok()
            .filter(|secs| (1..=600).contains(secs))
            .ok_or_else(|| {
                anyhow::anyhow!("LLM_TIMEOUT_SECS must be a number of seconds from 1 to 600")
            })?;
        let plan_effort = non_empty_var(get, "LLM_PLAN_REASONING_EFFORT")
            .map(|effort| {
                serde_json::from_value(serde_json::Value::String(effort)).map_err(|_| {
                    anyhow::anyhow!(
                        "LLM_PLAN_REASONING_EFFORT must be one of none, minimal, low, medium, high, xhigh, max"
                    )
                })
            })
            .transpose()?;
        Ok(Self {
            max_tokens,
            timeout: std::time::Duration::from_secs(timeout_secs),
            plan_effort,
        })
    }

    /// A client configuration for one gateway under these settings.
    pub fn config(
        &self,
        base_url: String,
        model: String,
        api_key: Option<String>,
    ) -> basile_connectors::llm::LlmConfig {
        basile_connectors::llm::LlmConfig {
            base_url,
            api_key,
            model,
            max_tokens: self.max_tokens,
            timeout: self.timeout,
            plan_effort: self.plan_effort,
        }
    }
}

/// Sign-in methods the deployment accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthSources {
    pub oidc: bool,
    pub local: bool,
}

impl AuthSources {
    fn parse(value: &str) -> anyhow::Result<Self> {
        let mut sources = Self {
            oidc: false,
            local: false,
        };
        for item in parse_comma_list(value) {
            match item.as_str() {
                "oidc" => sources.oidc = true,
                "local" => sources.local = true,
                other => anyhow::bail!("AUTH_SOURCES: unknown source '{other}' (use oidc, local)"),
            }
        }
        if !sources.oidc && !sources.local {
            anyhow::bail!("AUTH_SOURCES must enable at least one of oidc, local");
        }
        Ok(sources)
    }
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

        let auth_sources = AuthSources::parse(
            non_empty_var(&get, "AUTH_SOURCES")
                .as_deref()
                .unwrap_or("oidc"),
        )?;
        let read_only_mode = match non_empty_var(&get, "READ_ONLY_MODE").as_deref() {
            None | Some("false") => false,
            Some("true") => true,
            Some(_) => anyhow::bail!("READ_ONLY_MODE must be true or false"),
        };

        let llm_tuning = LlmTuning::parse(&get)?;
        let llm = match non_empty_var(&get, "LLM_BASE_URL") {
            Some(base_url) => {
                let model = non_empty_var(&get, "LLM_MODEL").ok_or_else(|| {
                    anyhow::anyhow!("LLM_MODEL is required when LLM_BASE_URL is set")
                })?;
                Some(llm_tuning.config(
                    base_url.trim_end_matches('/').to_string(),
                    model,
                    non_empty_var(&get, "LLM_API_KEY"),
                ))
            }
            None => None,
        };

        let agent_workers = match non_empty_var(&get, "AGENT_WORKERS") {
            None => 2,
            Some(value) => value.parse().map_err(|e| {
                anyhow::anyhow!("AGENT_WORKERS must be a non-negative integer: {e}")
            })?,
        };

        let secrets = non_empty_var(&get, "SECRETS_KEY")
            .map(|key| basile_store::secret_box::SecretBox::from_base64(key.trim()))
            .transpose()
            .map_err(|e| anyhow::anyhow!("{e}"))?;

        Ok(Config {
            database_url,
            bind_addr,
            metrics_addr: non_empty_var(&get, "METRICS_ADDR"),
            public_url,
            session_ttl: time::Duration::hours(session_ttl_hours),
            cookie_secure,
            oidc,
            platform_admin_groups: parse_comma_list(
                &get("PLATFORM_ADMIN_GROUPS").unwrap_or_default(),
            ),
            auth_sources,
            client_ip_header: non_empty_var(&get, "CLIENT_IP_HEADER"),
            read_only_mode,
            tools_file: non_empty_var(&get, "TOOLS_FILE"),
            web_dir: non_empty_var(&get, "WEB_DIR"),
            llm,
            llm_tuning,
            mcp_file: non_empty_var(&get, "MCP_FILE"),
            secrets,
            agent_workers,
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
        assert!(config.metrics_addr.is_none());
        assert_eq!(config.session_ttl, time::Duration::hours(8));
        assert!(config.oidc.is_none());
        assert!(config.llm.is_none());
        assert!(config.tools_file.is_none());
        assert!(config.web_dir.is_none());
        assert!(config.mcp_file.is_none());
        assert!(config.secrets.is_none());
        assert!(config.platform_admin_groups.is_empty());
        assert_eq!(
            config.auth_sources,
            AuthSources {
                oidc: true,
                local: false
            }
        );
        assert!(config.client_ip_header.is_none());
        assert!(!config.read_only_mode);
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
    fn auth_sources_parsing() {
        let sources = |value| AuthSources::parse(value);
        assert_eq!(
            sources("local").expect("local"),
            AuthSources {
                oidc: false,
                local: true
            }
        );
        assert_eq!(
            sources("oidc, local").expect("both"),
            AuthSources {
                oidc: true,
                local: true
            }
        );
        assert!(sources("ldap").is_err());
        assert!(sources(" , ").is_err());
    }

    #[test]
    fn platform_admin_groups_are_trimmed_and_empty_items_dropped() {
        let config = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://test"),
            ("PUBLIC_URL", "http://localhost"),
            ("PLATFORM_ADMIN_GROUPS", " admin , , ops "),
            ("READ_ONLY_MODE", "true"),
            ("CLIENT_IP_HEADER", "x-forwarded-for"),
        ]))
        .expect("config loads");

        assert_eq!(
            config.platform_admin_groups,
            vec!["admin".to_string(), "ops".to_string()]
        );
        assert!(config.read_only_mode);
        assert_eq!(config.client_ip_header.as_deref(), Some("x-forwarded-for"));
    }

    #[test]
    fn invalid_read_only_mode_errors() {
        let result = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://test"),
            ("PUBLIC_URL", "http://localhost"),
            ("READ_ONLY_MODE", "maybe"),
        ]));
        assert!(result.is_err());
    }

    #[test]
    fn agent_workers_default_and_override() {
        let base = [
            ("DATABASE_URL", "postgres://test"),
            ("PUBLIC_URL", "http://localhost"),
        ];
        let default = Config::from_lookup(lookup(&base)).expect("config");
        assert_eq!(default.agent_workers, 2);

        let mut env = base.to_vec();
        env.push(("AGENT_WORKERS", "0"));
        assert_eq!(
            Config::from_lookup(lookup(&env))
                .expect("config")
                .agent_workers,
            0
        );

        env[2] = ("AGENT_WORKERS", "-1");
        let err = Config::from_lookup(lookup(&env)).expect_err("negative");
        assert!(
            err.to_string()
                .starts_with("AGENT_WORKERS must be a non-negative integer")
        );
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
        assert_eq!(llm.max_tokens, 16_384);
        assert_eq!(llm.plan_effort, None);
    }

    #[test]
    fn llm_plan_reasoning_effort_parses_or_errors() {
        let with_effort = |value: &str| {
            Config::from_lookup(lookup(&[
                ("DATABASE_URL", "postgres://test"),
                ("PUBLIC_URL", "http://localhost"),
                ("LLM_BASE_URL", "https://llm.example"),
                ("LLM_MODEL", "model"),
                ("LLM_PLAN_REASONING_EFFORT", value),
            ]))
        };
        let llm = with_effort("medium")
            .expect("config loads")
            .llm
            .expect("llm");
        assert_eq!(
            llm.plan_effort,
            Some(basile_connectors::llm::ReasoningEffort::Medium)
        );
        let err = with_effort("fast").expect_err("unknown effort is rejected");
        assert!(
            err.to_string()
                .starts_with("LLM_PLAN_REASONING_EFFORT must be one of")
        );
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
        assert_eq!(timeout(None), std::time::Duration::from_secs(300));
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

    #[test]
    fn secrets_key_loads_when_valid() {
        let config = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://test"),
            ("PUBLIC_URL", "http://localhost"),
            (
                "SECRETS_KEY",
                "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=",
            ),
        ]))
        .unwrap();
        assert!(config.secrets.is_some());
    }

    #[test]
    fn invalid_secrets_key_errors_without_echoing_it() {
        let error = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://test"),
            ("PUBLIC_URL", "http://localhost"),
            ("SECRETS_KEY", "not-a-key"),
        ]))
        .unwrap_err();
        assert_eq!(error.to_string(), "SECRETS_KEY must be 32 bytes in base64");
        assert!(!error.to_string().contains("not-a-key"));
    }
}
