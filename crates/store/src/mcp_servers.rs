//! Stored MCP servers added from the UI; callers check ids, urls, and names first.

use rango::prelude::*;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::db;
pub use crate::models::McpServer;

/// Fields of a new server; `api_key` is already sealed.
pub struct NewServer<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub url: &'a str,
    pub enabled: bool,
    pub allowed_tools: Option<&'a [String]>,
    pub fan_out: Option<&'a serde_json::Value>,
    pub rest: Option<&'a serde_json::Value>,
    pub api_key: Option<Vec<u8>>,
}

/// What an update does to the stored key.
pub enum KeyChange {
    /// Leave the stored key unchanged.
    Keep,
    /// Remove the stored key.
    Remove,
    /// Replace the stored key.
    Set(Vec<u8>),
}

/// Editable fields of an existing server.
pub struct ServerUpdate<'a> {
    pub name: &'a str,
    pub url: &'a str,
    pub enabled: bool,
    pub allowed_tools: Option<&'a [String]>,
    pub fan_out: Option<&'a serde_json::Value>,
    pub rest: Option<&'a serde_json::Value>,
    pub api_key: KeyChange,
}

/// Every stored server, ordered by id.
pub async fn list(conn: &mut PgConnection) -> Result<Vec<McpServer>> {
    raw::<_, McpServer>(&mut *conn, "SELECT * FROM mcp_server ORDER BY id", vec![]).await
}

/// One server.
pub async fn get(conn: &mut PgConnection, id: &str) -> Result<Option<McpServer>> {
    let rows = raw::<_, McpServer>(
        &mut *conn,
        "SELECT * FROM mcp_server WHERE id = $1",
        vec![SqlValue::Text(id.to_string())],
    )
    .await?;
    Ok(rows.into_iter().next())
}

/// Insert; `false` when the id is already taken (ON CONFLICT (id) DO NOTHING RETURNING id).
/// created_at = updated_at = now().
pub async fn insert(conn: &mut PgConnection, server: &NewServer<'_>, by: Uuid) -> Result<bool> {
    let rows = raw::<_, McpServer>(
        &mut *conn,
        "INSERT INTO mcp_server \
         (id, name, url, enabled, allowed_tools, fan_out, rest, api_key, created_by, created_at, \
          updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, now(), now()) \
         ON CONFLICT (id) DO NOTHING \
         RETURNING *",
        vec![
            SqlValue::Text(server.id.to_string()),
            SqlValue::Text(server.name.to_string()),
            SqlValue::Text(server.url.to_string()),
            SqlValue::Bool(server.enabled),
            tools_value(server.allowed_tools),
            json_value(server.fan_out),
            json_value(server.rest),
            key_value(server.api_key.as_deref()),
            SqlValue::Uuid(by),
        ],
    )
    .await?;
    Ok(!rows.is_empty())
}

/// Update; `false` when no server has this id. updated_at = now(). KeyChange::Keep leaves
/// api_key untouched in one round trip.
pub async fn update(conn: &mut PgConnection, id: &str, change: &ServerUpdate<'_>) -> Result<bool> {
    let (replace_key, key) = match &change.api_key {
        KeyChange::Keep => (false, SqlValue::NullBytes),
        KeyChange::Remove => (true, SqlValue::NullBytes),
        KeyChange::Set(bytes) => (true, SqlValue::Bytes(bytes.clone())),
    };
    let rows = raw::<_, McpServer>(
        &mut *conn,
        "UPDATE mcp_server \
         SET name = $2, url = $3, enabled = $4, allowed_tools = $5, fan_out = $6, rest = $7, \
             api_key = CASE WHEN $8 THEN $9 ELSE api_key END, updated_at = now() \
         WHERE id = $1 \
         RETURNING *",
        vec![
            SqlValue::Text(id.to_string()),
            SqlValue::Text(change.name.to_string()),
            SqlValue::Text(change.url.to_string()),
            SqlValue::Bool(change.enabled),
            tools_value(change.allowed_tools),
            json_value(change.fan_out),
            json_value(change.rest),
            SqlValue::Bool(replace_key),
            key,
        ],
    )
    .await?;
    Ok(!rows.is_empty())
}

/// Delete the server with its tool policies and listed tools (`tool_policy.source_id`,
/// `mcp_tool.source_id`): a later server reusing the id must not inherit them. `false` when absent.
/// Callers run it in a transaction.
pub async fn delete(conn: &mut PgConnection, id: &str) -> Result<bool> {
    sqlx::query("DELETE FROM mcp_tool WHERE source_id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    sqlx::query("DELETE FROM tool_policy WHERE source_id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    let result = sqlx::query("DELETE FROM mcp_server WHERE id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await
        .map_err(db);
    Ok(result?.rows_affected() > 0)
}

fn tools_value(tools: Option<&[String]>) -> SqlValue {
    match tools {
        Some(tools) => {
            SqlValue::Json(serde_json::to_value(tools).expect("a string list always serializes"))
        }
        None => SqlValue::NullJson,
    }
}

fn json_value(value: Option<&serde_json::Value>) -> SqlValue {
    match value {
        Some(value) => SqlValue::Json(value.clone()),
        None => SqlValue::NullJson,
    }
}

fn key_value(key: Option<&[u8]>) -> SqlValue {
    match key {
        Some(key) => SqlValue::Bytes(key.to_vec()),
        None => SqlValue::NullBytes,
    }
}
