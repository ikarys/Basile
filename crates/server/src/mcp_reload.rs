//! Keeps the registry's database servers in step with the `mcp_server` table.

use basile_connectors::mcp::McpServer;
use basile_store::mcp_servers::McpServer as DbMcpServer;
use basile_store::secret_box::SecretBox;

/// Load the enabled database servers, open their keys, and swap them into `state.mcp`.
/// A server whose key cannot be opened (no `SECRETS_KEY`, wrong key, tampered value) is left out
/// with a warning naming only its id: calling it without its key would only fail.
pub async fn reload(state: &crate::AppState) -> anyhow::Result<()> {
    let mut conn = basile_store::acquire(&state.pool).await?;
    let rows = basile_store::mcp_servers::list(&mut conn).await?;
    let servers: Vec<McpServer> = rows
        .iter()
        .filter(|row| row.enabled.0)
        .filter_map(|row| to_server(row, state.config.secrets.as_ref()))
        .collect();
    state.mcp.set_db(servers);
    Ok(())
}

/// Reload every 30 s so every pod picks up the writes made on another one.
pub fn spawn(state: crate::AppState) {
    tokio::spawn(async move {
        let period = std::time::Duration::from_secs(30);
        // The caller reloads once at startup; the first tick comes one period later.
        let mut interval = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        loop {
            interval.tick().await;
            if let Err(error) = reload(&state).await {
                tracing::warn!(%error, "mcp servers reload failed");
            }
        }
    });
}

fn to_server(row: &DbMcpServer, secrets: Option<&SecretBox>) -> Option<McpServer> {
    let id = row.id.to_string();
    let name = row.name.to_string();
    let url = row.url.to_string();
    let allowed_tools = row
        .allowed_tools
        .as_ref()
        .and_then(|value| serde_json::from_value(value.0.clone()).ok());
    let fan_out = row
        .fan_out
        .as_ref()
        .and_then(|value| serde_json::from_value(value.0.clone()).ok());
    let token = match (&row.api_key, secrets) {
        (None, _) => None,
        (Some(bytes), Some(secrets)) => match secrets.open(&id, &bytes.0) {
            Ok(token) => Some(token),
            Err(error) => {
                tracing::warn!(id = %id, %error, "mcp server left out: api key cannot be opened");
                return None;
            }
        },
        (Some(_), None) => {
            tracing::warn!(id = %id, "mcp server left out: api key needs SECRETS_KEY");
            return None;
        }
    };
    let server = McpServer::new(id.clone(), name, url, token, allowed_tools, fan_out);
    let Some(rest) = &row.rest else {
        return Some(server);
    };
    // Called as an MCP server, a REST source would only fail; leave it out instead.
    let added = serde_json::from_value(rest.0.clone())
        .map_err(anyhow::Error::from)
        .and_then(|api| server.with_rest(api));
    match added {
        Ok(server) => Some(server),
        Err(error) => {
            tracing::warn!(id = %id, %error, "mcp server left out: invalid rest declaration");
            None
        }
    }
}
