use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use basile_domain::headers::Header;
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::model::CallToolRequestParams;
use rmcp::service::{Peer, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::auth::{AuthClient, AuthorizationManager, CredentialStore};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{RoleClient, ServiceExt};
use uuid::Uuid;

/// The credential store of one owner of an OAuth source: `None` is the source token, connected
/// by a platform admin; `Some(user)` is that user's own token.
pub type OAuthCredentials = Arc<dyn Fn(Option<Uuid>) -> Arc<dyn CredentialStore> + Send + Sync>;

type Sessions = HashMap<Option<Uuid>, RunningService<RoleClient, ()>>;

/// A per-server fan-out declaration: repeat calls of tools that expose `argument` once per value.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FanOut {
    pub argument: String,
    pub values: Vec<String>,
}

/// A configured MCP server.
#[derive(Clone)]
pub struct McpServer {
    pub id: String,
    pub name: String,
    pub url: String,
    headers: Vec<Header>,
    allowed_tools: Option<Vec<String>>,
    fan_out: Option<FanOut>,
    /// Set on an OAuth source, which sends no headers.
    oauth: Option<OAuthCredentials>,
    /// Who the calls are made for; see [`McpServer::for_requester`].
    requester: Option<Uuid>,
    /// The open sessions, one per token owner (`None`: the source token or the headers), shared
    /// by every clone of this server.
    sessions: Arc<tokio::sync::Mutex<Sessions>>,
}

impl std::fmt::Debug for McpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServer")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("url", &self.url)
            .field("header_names", &self.header_names())
            .field("allowed_tools", &self.allowed_tools)
            .field("fan_out", &self.fan_out)
            .field("oauth", &self.oauth.is_some())
            .field("requester", &self.requester)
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
    #[serde(default)]
    fan_out: Option<FanOut>,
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

/// Validate a fan-out declaration; the message names the first problem.
pub fn check_fan_out(f: &FanOut) -> Result<(), String> {
    let argument = &f.argument;
    if argument.is_empty() || argument.chars().count() > 64 {
        return Err("argument must be 1..=64 characters".into());
    }
    match argument.chars().next() {
        Some(c) if c.is_ascii_alphabetic() => {}
        _ => return Err("argument must start with a letter".into()),
    }
    if !argument
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err("argument may contain only ASCII letters, digits, _ or -".into());
    }

    if f.values.is_empty() || f.values.len() > 8 {
        return Err("values must have 1..=8 entries".into());
    }
    let mut seen = HashSet::new();
    for value in &f.values {
        if value.is_empty() || value.chars().count() > 128 {
            return Err("each value must be 1..=128 characters".into());
        }
        if value.chars().any(char::is_control) {
            return Err("values must not contain control characters".into());
        }
        if !seen.insert(value.clone()) {
            return Err("values must not contain duplicates".into());
        }
    }
    Ok(())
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
        if let Some(Err(msg)) = entry.fan_out.as_ref().map(check_fan_out) {
            anyhow::bail!("mcp server {id}: fan_out: {msg}");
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

        let headers = match token {
            Some(token) => vec![Header {
                name: "Authorization".into(),
                value: format!("Bearer {token}"),
            }],
            None => Vec::new(),
        };

        servers.push(McpServer {
            id,
            name: entry.name,
            url: entry.url,
            headers,
            allowed_tools: entry.allowed_tools,
            fan_out: entry.fan_out,
            oauth: None,
            requester: None,
            sessions: Arc::default(),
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
    /// and `url`; `headers` are sent with every request.
    pub fn new(
        id: String,
        name: String,
        url: String,
        headers: Vec<Header>,
        allowed_tools: Option<Vec<String>>,
        fan_out: Option<FanOut>,
    ) -> Self {
        Self {
            id,
            name,
            url,
            headers,
            allowed_tools,
            fan_out,
            oauth: None,
            requester: None,
            sessions: Arc::default(),
        }
    }

    /// Make this an OAuth source: each session takes its token from `credentials`.
    pub fn with_oauth(mut self, credentials: OAuthCredentials) -> Self {
        self.oauth = Some(credentials);
        self
    }

    /// Whether the source authenticates with OAuth.
    pub fn is_oauth(&self) -> bool {
        self.oauth.is_some()
    }

    /// A clone whose calls are made for `user`: on an OAuth source, with the user's own token
    /// when they connected one, else with the source token. `None` (background runs, admin
    /// probes) always uses the source token. Sessions stay shared with `self`.
    pub fn for_requester(&self, user: Option<Uuid>) -> Self {
        Self {
            requester: user,
            ..self.clone()
        }
    }

    /// The names of the configured headers; the values never leave this type.
    pub fn header_names(&self) -> Vec<String> {
        self.headers.iter().map(|h| h.name.clone()).collect()
    }

    /// The tool allowlist, `None` when every tool is allowed.
    pub fn allowed_tools(&self) -> Option<&[String]> {
        self.allowed_tools.as_deref()
    }

    /// The fan-out declaration, `None` when the server takes no partition argument.
    pub fn fan_out(&self) -> Option<&FanOut> {
        self.fan_out.as_ref()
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

        let started = std::time::Instant::now();
        let result =
            tokio::time::timeout(Duration::from_secs(120), self.call_tool_inner(name, args))
                .await
                .map_err(|_| anyhow::anyhow!("mcp server {}: timed out after 120 s", self.id))
                .and_then(|called| called);
        let outcome = if result.is_ok() { "ok" } else { "error" };
        metrics::counter!("basile_mcp_calls_total", "server" => self.id.clone(), "outcome" => outcome)
            .increment(1);
        metrics::histogram!("basile_mcp_call_duration_seconds", "server" => self.id.clone())
            .record(started.elapsed().as_secs_f64());
        result
    }

    /// The token owner of the next call: the requester when they have a usable token of their
    /// own, else the source. Headers sources have one owner.
    async fn owner(&self, sessions: &Sessions) -> Option<Uuid> {
        let (Some(oauth), Some(user)) = (&self.oauth, self.requester) else {
            return None;
        };
        let open = sessions
            .get(&Some(user))
            .is_some_and(|s| !s.peer().is_transport_closed());
        if open {
            return Some(user);
        }
        match oauth(Some(user)).load().await {
            Ok(Some(credentials)) if credentials.token_response.is_some() => Some(user),
            _ => None,
        }
    }

    /// Open the owner's session on first use and reuse it until the transport closes.
    async fn peer(&self) -> anyhow::Result<(Peer<RoleClient>, bool)> {
        let mut sessions = self.sessions.lock().await;
        let owner = self.owner(&sessions).await;

        if let Some(service) = sessions.get(&owner) {
            let peer = service.peer();
            if !peer.is_transport_closed() {
                return Ok((peer.clone(), true));
            }
        }

        let mut config = StreamableHttpClientTransportConfig::with_uri(self.url.clone());
        let mut custom_headers = HashMap::new();
        for header in &self.headers {
            let name = HeaderName::from_bytes(header.name.as_bytes()).map_err(|_| {
                anyhow::anyhow!("mcp server {}: invalid header {}", self.id, header.name)
            })?;
            let mut value = HeaderValue::from_str(&header.value).map_err(|_| {
                anyhow::anyhow!("mcp server {}: invalid header {}", self.id, header.name)
            })?;
            value.set_sensitive(true);
            custom_headers.insert(name, value);
        }
        config.custom_headers = custom_headers;

        let service = match &self.oauth {
            None => ().serve(StreamableHttpClientTransport::from_config(config)).await,
            Some(oauth) => {
                let client = self.auth_client(oauth(owner)).await?;
                ().serve(StreamableHttpClientTransport::with_client(client, config))
                    .await
            }
        }
        .map_err(|e| anyhow::anyhow!("mcp server {}: {e}", self.id))?;

        let peer = service.peer().clone();
        sessions.insert(owner, service);
        Ok((peer, false))
    }

    /// An HTTP client that adds the stored token and refreshes it; fails when there is none.
    async fn auth_client(
        &self,
        store: Arc<dyn CredentialStore>,
    ) -> anyhow::Result<AuthClient<reqwest::Client>> {
        let mut manager = AuthorizationManager::new_allowing_private_addresses(self.url.as_str())
            .await
            .map_err(|e| anyhow::anyhow!("mcp server {}: oauth: {e}", self.id))?;
        manager.set_credential_store(ArcStore(store));
        let connected = manager
            .initialize_from_store()
            .await
            .map_err(|e| anyhow::anyhow!("mcp server {}: oauth: {e}", self.id))?;
        if !connected {
            anyhow::bail!(
                "mcp server {}: not connected; connect it on the Sources page",
                self.id
            );
        }
        Ok(AuthClient::new(reqwest::Client::default(), manager))
    }

    /// Close every owner's session, so the next call opens one with the current connection.
    pub async fn reset(&self) {
        self.drop_session().await;
    }

    /// Drop the owners' stored services so their drop guards cancel the background tasks.
    async fn drop_session(&self) {
        self.sessions.lock().await.clear();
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
                async move {
                    match peer.call_tool(params).await {
                        // The server answered: its message is for the caller, like `isError`.
                        Err(rmcp::service::ServiceError::McpError(e)) => Ok(Err(e.message)),
                        other => other.map(Ok),
                    }
                }
            })
            .await?;
        let result = match result {
            Ok(result) => result,
            Err(message) => {
                return Ok(serde_json::json!({
                    "isError": true,
                    "content": [{ "type": "text", "text": message }],
                }));
            }
        };

        serde_json::to_value(&result)
            .map_err(|e| anyhow::anyhow!("mcp server {}: serialize tool result: {e}", self.id))
    }
}

/// `set_credential_store` takes a store by value; this lends it a shared one.
pub(crate) struct ArcStore(pub(crate) Arc<dyn CredentialStore>);

#[async_trait::async_trait]
impl CredentialStore for ArcStore {
    async fn load(
        &self,
    ) -> Result<Option<rmcp::transport::auth::StoredCredentials>, rmcp::transport::auth::AuthError>
    {
        self.0.load().await
    }

    async fn save(
        &self,
        credentials: rmcp::transport::auth::StoredCredentials,
    ) -> Result<(), rmcp::transport::auth::AuthError> {
        self.0.save(credentials).await
    }

    async fn clear(&self) -> Result<(), rmcp::transport::auth::AuthError> {
        self.0.clear().await
    }

    async fn on_refresh_token_rejected(
        &self,
        credentials: &rmcp::transport::auth::StoredCredentials,
    ) -> Result<(), rmcp::transport::auth::AuthError> {
        self.0.on_refresh_token_rejected(credentials).await
    }

    async fn acquire_refresh_guard(
        &self,
    ) -> Result<
        Option<rmcp::transport::auth::CredentialRefreshGuard>,
        rmcp::transport::auth::AuthError,
    > {
        self.0.acquire_refresh_guard().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_lists_file_then_database_servers() {
        let a = McpServer::new(
            "a".into(),
            "a".into(),
            "http://x".into(),
            Vec::new(),
            None,
            None,
        );
        let registry = Registry::new(vec![a]);
        let ids = |r: &Registry| {
            r.snapshot()
                .iter()
                .map(|s| s.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&registry), vec!["a"]);

        let b = McpServer::new(
            "b".into(),
            "b".into(),
            "http://x".into(),
            Vec::new(),
            None,
            None,
        );
        registry.set_db(vec![b]);
        assert_eq!(ids(&registry), vec!["a", "b"]);

        registry.set_db(Vec::new());
        assert_eq!(ids(&registry), vec!["a"]);
        assert!(registry.is_file("a"));
        assert!(!registry.is_file("b"));
    }

    #[test]
    fn registry_drops_a_database_server_that_reuses_a_file_id() {
        let a = McpServer::new(
            "a".into(),
            "file".into(),
            "http://x".into(),
            Vec::new(),
            None,
            None,
        );
        let registry = Registry::new(vec![a]);
        let a_other = McpServer::new(
            "a".into(),
            "other".into(),
            "http://x".into(),
            Vec::new(),
            None,
            None,
        );
        let c = McpServer::new(
            "c".into(),
            "c".into(),
            "http://x".into(),
            Vec::new(),
            None,
            None,
        );
        registry.set_db(vec![a_other, c]);
        let snapshot = registry.snapshot();
        let ids: Vec<String> = snapshot.iter().map(|s| s.id.clone()).collect();
        assert_eq!(ids, vec!["a", "c"]);
        assert_eq!(snapshot.iter().find(|s| s.id == "a").unwrap().name, "file");
    }

    #[test]
    fn a_snapshot_survives_a_reload() {
        let a = McpServer::new(
            "a".into(),
            "a".into(),
            "http://x".into(),
            Vec::new(),
            None,
            None,
        );
        let registry = Registry::new(vec![a]);
        let old = registry.snapshot();
        let b = McpServer::new(
            "b".into(),
            "b".into(),
            "http://x".into(),
            Vec::new(),
            None,
            None,
        );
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
        assert_eq!(servers[0].header_names(), vec!["Authorization"]);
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
    fn fan_out_validation_accepts_a_valid_declaration() {
        let fan_out = FanOut {
            argument: "tenant".into(),
            values: vec!["0:0".into(), "0:1".into()],
        };
        assert!(check_fan_out(&fan_out).is_ok());
    }

    #[test]
    fn fan_out_validation_rejects_an_empty_values_list() {
        let fan_out = FanOut {
            argument: "tenant".into(),
            values: Vec::new(),
        };
        let err = check_fan_out(&fan_out).unwrap_err();
        assert!(err.contains("values"));
    }

    #[test]
    fn fan_out_validation_rejects_nine_values() {
        let fan_out = FanOut {
            argument: "tenant".into(),
            values: (0..9).map(|i| i.to_string()).collect(),
        };
        let err = check_fan_out(&fan_out).unwrap_err();
        assert!(err.contains("1..=8"));
    }

    #[test]
    fn fan_out_validation_rejects_a_bad_argument_name() {
        let fan_out = FanOut {
            argument: "9tenant".into(),
            values: vec!["0:0".into()],
        };
        let err = check_fan_out(&fan_out).unwrap_err();
        assert!(err.contains("argument"));
    }

    #[test]
    fn fan_out_validation_rejects_a_duplicate_value() {
        let fan_out = FanOut {
            argument: "tenant".into(),
            values: vec!["0:0".into(), "0:0".into()],
        };
        let err = check_fan_out(&fan_out).unwrap_err();
        assert!(err.contains("duplicate"));
    }

    #[test]
    fn fan_out_is_parsed_from_yaml() {
        let text = "servers:\n  - id: a\n    name: A\n    url: http://127.0.0.1/mcp\n    fan_out:\n      argument: tenant\n      values: [\"0:0\", \"0:1\"]\n";
        let servers = from_yaml(text, |_| None).unwrap();
        let fan_out = servers[0].fan_out().expect("fan_out is set");
        assert_eq!(fan_out.argument, "tenant");
        assert_eq!(fan_out.values, vec!["0:0", "0:1"]);
    }

    #[test]
    fn debug_does_not_contain_header_value() {
        let server = McpServer::new(
            "a".into(),
            "A".into(),
            "http://127.0.0.1/mcp".into(),
            vec![Header {
                name: "Authorization".into(),
                value: "secret".into(),
            }],
            None,
            None,
        );
        let debug = format!("{server:?}");
        assert!(!debug.contains("secret"));
        assert!(debug.contains("Authorization"));
    }

    #[tokio::test]
    async fn call_tool_outside_allowlist_fails_without_connecting() {
        let server = McpServer::new(
            "a".into(),
            "A".into(),
            "http://127.0.0.1:9/mcp".into(),
            Vec::new(),
            Some(vec!["allowed".into()]),
            None,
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
            Vec::new(),
            None,
            None,
        );
        let b = a.clone();
        let c = McpServer::new(
            "c".into(),
            "C".into(),
            "http://127.0.0.1/mcp".into(),
            Vec::new(),
            None,
            None,
        );

        assert!(Arc::ptr_eq(&a.sessions, &b.sessions));
        assert!(!Arc::ptr_eq(&a.sessions, &c.sessions));
    }

    #[tokio::test]
    #[ignore]
    async fn lists_tools_from_live_server() {
        let url = std::env::var("MCP_TEST_URL").expect("MCP_TEST_URL is set");
        let server = McpServer::new("live".into(), "Live".into(), url, Vec::new(), None, None);

        let tools = server.list_tools().await.unwrap();
        assert!(!tools.is_empty());
    }
}
