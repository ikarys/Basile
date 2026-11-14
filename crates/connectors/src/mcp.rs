use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use rmcp::model::CallToolRequestParams;
use rmcp::service::{Peer, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{RoleClient, ServiceExt};

/// A configured MCP server.
#[derive(Clone)]
pub struct McpServer {
    pub id: String,
    pub name: String,
    pub url: String,
    token: Option<String>,
    allowed_tools: Option<Vec<String>>,
    /// The open session, shared by every clone of this server; `None` until first use.
    session: Arc<tokio::sync::Mutex<Option<RunningService<RoleClient, ()>>>>,
}

impl std::fmt::Debug for McpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServer")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("url", &self.url)
            .field(
                "token",
                &self.token.as_ref().map(|_| "<redacted>".to_string()),
            )
            .field("allowed_tools", &self.allowed_tools)
            .finish()
    }
}

/// A tool exposed by an MCP server.
#[derive(Clone, Debug, serde::Serialize)]
pub struct McpTool {
    pub name: String,
    pub description: String,
    /// The server's own claim; untrusted. `None` when it sent no hint.
    pub read_only_hint: Option<bool>,
    pub destructive_hint: Option<bool>,
    /// JSON Schema of the arguments; untrusted, forwarded to the model as is.
    pub input_schema: serde_json::Value,
}

#[derive(serde::Deserialize)]
struct ServersFile {
    #[serde(default)]
    servers: Option<Vec<ServerEntry>>,
}

#[derive(serde::Deserialize)]
struct ServerEntry {
    id: String,
    name: String,
    url: String,
    #[serde(default = "default_true")]
    enabled: bool,
    token_env: Option<String>,
    allowed_tools: Option<Vec<String>>,
}

fn default_true() -> bool {
    true
}

/// Ids are `[a-z0-9-]+`, at most 64 characters (the database column width).
pub fn valid_id(id: &str) -> bool {
    id.len() <= 64
        && !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Parse and validate the servers file.
pub fn from_yaml(
    text: &str,
    env: impl Fn(&str) -> Option<String>,
) -> anyhow::Result<Vec<McpServer>> {
    let file: ServersFile =
        serde_norway::from_str(text).map_err(|e| anyhow::anyhow!("parse mcp servers file: {e}"))?;

    let mut servers = Vec::new();
    let mut seen = HashSet::new();

    for entry in file.servers.unwrap_or_default() {
        let id = entry.id;
        if !valid_id(&id) {
            anyhow::bail!("mcp server {id}: id must match [a-z0-9-]+");
        }
        if !seen.insert(id.clone()) {
            anyhow::bail!("mcp server {id}: duplicate id");
        }
        if entry.name.trim().is_empty() {
            anyhow::bail!("mcp server {id}: name must not be empty");
        }
        if !entry.url.starts_with("http://") && !entry.url.starts_with("https://") {
            anyhow::bail!("mcp server {id}: url must start with http:// or https://");
        }

        let token_env = entry.token_env;
        let token = match &token_env {
            Some(var) => env(var).filter(|value| !value.is_empty()),
            None => None,
        };

        if entry.enabled && token_env.is_some() && token.is_none() {
            let var = token_env.as_deref().unwrap_or_default();
            anyhow::bail!("mcp server {id}: token_env {var} is not set");
        }

        if !entry.enabled {
            continue;
        }

        servers.push(McpServer {
            id,
            name: entry.name,
            url: entry.url,
            token,
            allowed_tools: entry.allowed_tools,
            session: Arc::default(),
        });
    }

    Ok(servers)
}

/// Load the servers file from an optional path.
pub fn load(path: Option<&str>) -> anyhow::Result<Vec<McpServer>> {
    match path {
        None => Ok(Vec::new()),
        Some(path) => {
            let text =
                std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("read {path}: {e}"))?;
            from_yaml(&text, |var| std::env::var(var).ok())
        }
    }
}

/// The servers the app uses: those of the file, fixed at startup, then those of the database,
/// swapped in by `set_db`. Readers take a snapshot, so a reload never changes a list in use.
pub struct Registry {
    file: Vec<McpServer>,
    current: std::sync::RwLock<Arc<Vec<McpServer>>>,
}

impl Registry {
    /// A registry holding only the file servers.
    pub fn new(file: Vec<McpServer>) -> Self {
        let current = std::sync::RwLock::new(Arc::new(file.clone()));
        Self { file, current }
    }

    /// The servers in use now: file servers first, then database servers.
    pub fn snapshot(&self) -> Arc<Vec<McpServer>> {
        self.current
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Replace the database servers. One whose id is a file server's is dropped (with a
    /// `tracing::warn!(id, "...")`): the file wins, ids stay unique.
    pub fn set_db(&self, db: Vec<McpServer>) {
        let file_ids: HashSet<&str> = self.file.iter().map(|s| s.id.as_str()).collect();
        let mut servers = self.file.clone();
        for server in db {
            if file_ids.contains(server.id.as_str()) {
                tracing::warn!(
                    id = %server.id,
                    "database mcp server id collides with a file server"
                );
                continue;
            }
            servers.push(server);
        }
        *self.current.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(servers);
    }

    /// Whether `id` is declared in the file (those cannot be edited from the UI).
    pub fn is_file(&self, id: &str) -> bool {
        self.file.iter().any(|s| s.id == id)
    }
}

impl McpServer {
    /// A server from another source than the file (the database). The caller has validated `id`
    /// and `url`; `token` is sent as `Authorization: Bearer`.
    pub fn new(
        id: String,
        name: String,
        url: String,
        token: Option<String>,
        allowed_tools: Option<Vec<String>>,
    ) -> Self {
        Self {
            id,
            name,
            url,
            token,
            allowed_tools,
            session: Arc::default(),
        }
    }

    /// Whether a token is sent; the token itself never leaves this type.
    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    /// The tool allowlist, `None` when every tool is allowed.
    pub fn allowed_tools(&self) -> Option<&[String]> {
        self.allowed_tools.as_deref()
    }

    /// Whether a tool name passes the allowlist.
    pub fn allows(&self, tool: &str) -> bool {
        match &self.allowed_tools {
            Some(allowed) => allowed.iter().any(|name| name == tool),
            None => true,
        }
    }

    /// Tools offered by the server, filtered by the allowlist, sorted by name.
    pub async fn list_tools(&self) -> anyhow::Result<Vec<McpTool>> {
        tokio::time::timeout(Duration::from_secs(10), self.list_tools_inner())
            .await
            .map_err(|_| anyhow::anyhow!("mcp server {}: timed out after 10 s", self.id))?
    }

    /// Call one tool; refuses a tool outside the allowlist.
    pub async fn call_tool(
        &self,
        name: &str,
        args: serde_json::Map<String, serde_json::Value>,
    ) -> anyhow::Result<serde_json::Value> {
        if !self.allows(name) {
            anyhow::bail!("mcp server {}: tool {name} is not allowed", self.id);
        }

        tokio::time::timeout(Duration::from_secs(120), self.call_tool_inner(name, args))
            .await
            .map_err(|_| anyhow::anyhow!("mcp server {}: timed out after 120 s", self.id))?
    }

    /// Open the session on first use and reuse it until the transport closes.
    async fn peer(&self) -> anyhow::Result<(Peer<RoleClient>, bool)> {
        let mut session = self.session.lock().await;

        if let Some(service) = session.as_ref() {
            let peer = service.peer();
            if !peer.is_transport_closed() {
                return Ok((peer.clone(), true));
            }
        }

        let mut config = StreamableHttpClientTransportConfig::with_uri(self.url.clone());
        if let Some(token) = &self.token {
            config = config.auth_header(token.clone());
        }

        let transport = StreamableHttpClientTransport::from_config(config);
        let service = ()
            .serve(transport)
            .await
            .map_err(|e| anyhow::anyhow!("mcp server {}: {e}", self.id))?;

        let peer = service.peer().clone();
        *session = Some(service);
        Ok((peer, false))
    }

    /// Drop the stored service so its drop guard cancels the background task.
    async fn drop_session(&self) {
        self.session.lock().await.take();
    }

    // A server-answered error leaves the session usable; anything else does not.
    fn session_broken(e: &rmcp::service::ServiceError) -> bool {
        !matches!(e, rmcp::service::ServiceError::McpError(_))
    }

    async fn with_session<T, F, Fut>(&self, op: F) -> anyhow::Result<T>
    where
        F: Fn(Peer<RoleClient>) -> Fut,
        Fut: std::future::Future<Output = Result<T, rmcp::service::ServiceError>>,
    {
        let (peer, reused) = self.peer().await?;

        match op(peer).await {
            Ok(value) => Ok(value),
            Err(e) => {
                if Self::session_broken(&e) {
                    self.drop_session().await;
                    // A reused session may have died since the last call: retry once on a fresh one.
                    if reused {
                        let (peer, _) = self.peer().await?;
                        return op(peer)
                            .await
                            .map_err(|e| anyhow::anyhow!("mcp server {}: {e}", self.id));
                    }
                }
                Err(anyhow::anyhow!("mcp server {}: {e}", self.id))
            }
        }
    }

    async fn list_tools_inner(&self) -> anyhow::Result<Vec<McpTool>> {
        let tools = self
            .with_session(|peer| async move { peer.list_all_tools().await })
            .await?;

        let mut out: Vec<McpTool> = tools
            .into_iter()
            .map(|tool| McpTool {
                name: tool.name.into_owned(),
                description: tool
                    .description
                    .map(|description| description.into_owned())
                    .unwrap_or_default(),
                read_only_hint: tool.annotations.as_ref().and_then(|a| a.read_only_hint),
                destructive_hint: tool.annotations.as_ref().and_then(|a| a.destructive_hint),
                input_schema: serde_json::Value::Object((*tool.input_schema).clone()),
            })
            .filter(|tool| self.allows(&tool.name))
            .collect();

        out.sort_by(|a, b| a.name.cmp(&b.name));

        Ok(out)
    }

    async fn call_tool_inner(
        &self,
        name: &str,
        args: serde_json::Map<String, serde_json::Value>,
    ) -> anyhow::Result<serde_json::Value> {
        let params = {
            let mut params = CallToolRequestParams::new(name.to_string());
            params.arguments = Some(args);
            params
        };
        // The closure may run twice (one retry), so each attempt gets its own copy.
        let result = self
            .with_session(|peer| {
                let params = params.clone();
                async move { peer.call_tool(params).await }
            })
            .await?;

        serde_json::to_value(&result)
            .map_err(|e| anyhow::anyhow!("mcp server {}: serialize tool result: {e}", self.id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_lists_file_then_database_servers() {
        let a = McpServer::new("a".into(), "a".into(), "http://x".into(), None, None);
        let registry = Registry::new(vec![a]);
        let ids = |r: &Registry| {
            r.snapshot()
                .iter()
                .map(|s| s.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&registry), vec!["a"]);

        let b = McpServer::new("b".into(), "b".into(), "http://x".into(), None, None);
        registry.set_db(vec![b]);
        assert_eq!(ids(&registry), vec!["a", "b"]);

        registry.set_db(Vec::new());
        assert_eq!(ids(&registry), vec!["a"]);
        assert!(registry.is_file("a"));
        assert!(!registry.is_file("b"));
    }

    #[test]
    fn registry_drops_a_database_server_that_reuses_a_file_id() {
        let a = McpServer::new("a".into(), "file".into(), "http://x".into(), None, None);
        let registry = Registry::new(vec![a]);
        let a_other = McpServer::new("a".into(), "other".into(), "http://x".into(), None, None);
        let c = McpServer::new("c".into(), "c".into(), "http://x".into(), None, None);
        registry.set_db(vec![a_other, c]);
        let snapshot = registry.snapshot();
        let ids: Vec<String> = snapshot.iter().map(|s| s.id.clone()).collect();
        assert_eq!(ids, vec!["a", "c"]);
        assert_eq!(snapshot.iter().find(|s| s.id == "a").unwrap().name, "file");
    }

    #[test]
    fn a_snapshot_survives_a_reload() {
        let a = McpServer::new("a".into(), "a".into(), "http://x".into(), None, None);
        let registry = Registry::new(vec![a]);
        let old = registry.snapshot();
        let b = McpServer::new("b".into(), "b".into(), "http://x".into(), None, None);
        registry.set_db(vec![b]);
        assert_eq!(old.len(), 1);
    }

    #[test]
    fn defaults_allow_everything() {
        let text = "servers:\n  - id: a\n    name: A\n    url: http://127.0.0.1/mcp\n";
        let servers = from_yaml(text, |_| None).unwrap();
        assert_eq!(servers.len(), 1);
        assert!(servers[0].allows("any-tool"));
    }

    #[test]
    fn disabled_entry_is_dropped_but_still_validated() {
        let text =
            "servers:\n  - id: a\n    name: A\n    url: ftp://127.0.0.1/mcp\n    enabled: false\n";
        let err = from_yaml(text, |_| None).unwrap_err();
        assert!(
            err.to_string()
                .contains("url must start with http:// or https://")
        );
    }

    #[test]
    fn duplicate_id_is_rejected() {
        let text = "servers:\n  - id: a\n    name: A\n    url: http://127.0.0.1/mcp\n  - id: a\n    name: B\n    url: http://127.0.0.2/mcp\n";
        let err = from_yaml(text, |_| None).unwrap_err();
        assert!(err.to_string().contains("duplicate id"));
    }

    #[test]
    fn token_is_resolved_through_env_closure() {
        let text = "servers:\n  - id: a\n    name: A\n    url: http://127.0.0.1/mcp\n    token_env: TOKEN\n";
        let servers = from_yaml(text, |var| {
            if var == "TOKEN" {
                Some("secret".to_string())
            } else {
                None
            }
        })
        .unwrap();
        assert_eq!(servers[0].token.as_deref(), Some("secret"));
    }

    #[test]
    fn missing_token_env_on_enabled_server_errors_with_variable_name() {
        let text = "servers:\n  - id: a\n    name: A\n    url: http://127.0.0.1/mcp\n    token_env: TOKEN\n";
        let err = from_yaml(text, |_| None).unwrap_err();
        assert!(err.to_string().contains("TOKEN"));
    }

    #[test]
    fn missing_token_env_on_disabled_server_is_ok() {
        let text = "servers:\n  - id: a\n    name: A\n    url: http://127.0.0.1/mcp\n    enabled: false\n    token_env: TOKEN\n";
        let servers = from_yaml(text, |_| None).unwrap();
        assert!(servers.is_empty());
    }

    #[test]
    fn allowlist_controls_allows() {
        let text = "servers:\n  - id: a\n    name: A\n    url: http://127.0.0.1/mcp\n    allowed_tools: [one, two]\n";
        let servers = from_yaml(text, |_| None).unwrap();
        assert!(servers[0].allows("one"));
        assert!(!servers[0].allows("three"));
    }

    #[test]
    fn debug_does_not_contain_token() {
        let server = McpServer::new(
            "a".into(),
            "A".into(),
            "http://127.0.0.1/mcp".into(),
            Some("secret".into()),
            None,
        );
        let debug = format!("{server:?}");
        assert!(!debug.contains("secret"));
        assert!(debug.contains("<redacted>"));
    }

    #[tokio::test]
    async fn call_tool_outside_allowlist_fails_without_connecting() {
        let server = McpServer::new(
            "a".into(),
            "A".into(),
            "http://127.0.0.1:9/mcp".into(),
            None,
            Some(vec!["allowed".into()]),
        );

        let err = server
            .call_tool("other", serde_json::Map::new())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not allowed"));
    }

    #[test]
    fn clones_share_the_session() {
        let a = McpServer::new(
            "a".into(),
            "A".into(),
            "http://127.0.0.1/mcp".into(),
            None,
            None,
        );
        let b = a.clone();
        let c = McpServer::new(
            "c".into(),
            "C".into(),
            "http://127.0.0.1/mcp".into(),
            None,
            None,
        );

        assert!(Arc::ptr_eq(&a.session, &b.session));
        assert!(!Arc::ptr_eq(&a.session, &c.session));
    }

    #[tokio::test]
    #[ignore]
    async fn lists_tools_from_live_server() {
        let url = std::env::var("MCP_TEST_URL").expect("MCP_TEST_URL is set");
        let server = McpServer::new("live".into(), "Live".into(), url, None, None);

        let tools = server.list_tools().await.unwrap();
        assert!(!tools.is_empty());
    }
}
