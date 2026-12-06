//! Stored MCP servers added from the UI; callers check ids, urls, and names first.

use basile_domain::headers::Header;
use rango::prelude::*;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::db;
pub use crate::models::McpServer;
use crate::secret_box::SecretBox;

/// Fields of a new server; `headers` is already sealed.
pub struct NewServer<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub url: &'a str,
    pub enabled: bool,
    pub allowed_tools: Option<&'a [String]>,
    pub fan_out: Option<&'a serde_json::Value>,
    pub headers: Option<Vec<u8>>,
}

/// What an update does to the stored headers.
pub enum HeadersChange {
    /// Leave the stored headers unchanged.
    Keep,
    /// Remove the stored headers.
    Remove,
    /// Replace the stored headers.
    Set(Vec<u8>),
}

/// Editable fields of an existing server.
pub struct ServerUpdate<'a> {
    pub name: &'a str,
    pub url: &'a str,
    pub enabled: bool,
    pub allowed_tools: Option<&'a [String]>,
    pub fan_out: Option<&'a serde_json::Value>,
    pub headers: HeadersChange,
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
         (id, name, url, enabled, allowed_tools, fan_out, headers, created_by, created_at, \
          updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now(), now()) \
         ON CONFLICT (id) DO NOTHING \
         RETURNING *",
        vec![
            SqlValue::Text(server.id.to_string()),
            SqlValue::Text(server.name.to_string()),
            SqlValue::Text(server.url.to_string()),
            SqlValue::Bool(server.enabled),
            tools_value(server.allowed_tools),
            json_value(server.fan_out),
            bytes_value(server.headers.as_deref()),
            SqlValue::Uuid(by),
        ],
    )
    .await?;
    Ok(!rows.is_empty())
}

/// Update; `false` when no server has this id. updated_at = now(). HeadersChange::Keep leaves
/// headers untouched in one round trip.
pub async fn update(conn: &mut PgConnection, id: &str, change: &ServerUpdate<'_>) -> Result<bool> {
    let (replace_headers, headers) = match &change.headers {
        HeadersChange::Keep => (false, SqlValue::NullBytes),
        HeadersChange::Remove => (true, SqlValue::NullBytes),
        HeadersChange::Set(bytes) => (true, SqlValue::Bytes(bytes.clone())),
    };
    let rows = raw::<_, McpServer>(
        &mut *conn,
        "UPDATE mcp_server \
         SET name = $2, url = $3, enabled = $4, allowed_tools = $5, fan_out = $6, \
             headers = CASE WHEN $7 THEN $8 ELSE headers END, updated_at = now() \
         WHERE id = $1 \
         RETURNING *",
        vec![
            SqlValue::Text(id.to_string()),
            SqlValue::Text(change.name.to_string()),
            SqlValue::Text(change.url.to_string()),
            SqlValue::Bool(change.enabled),
            tools_value(change.allowed_tools),
            json_value(change.fan_out),
            SqlValue::Bool(replace_headers),
            headers,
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

/// Seal `headers` as `secret_box` ciphertext bound to `id`.
pub fn seal_headers(secrets: &SecretBox, id: &str, headers: &[Header]) -> Vec<u8> {
    let json = serde_json::to_string(headers).expect("a header list always serializes");
    secrets.seal(id, &json)
}

/// Open the `secret_box` ciphertext bound to `id`; the error never carries the plaintext.
pub fn open_headers(secrets: &SecretBox, id: &str, sealed: &[u8]) -> Result<Vec<Header>, String> {
    let json = secrets
        .open(id, sealed)
        .map_err(|_| "headers cannot be opened".to_string())?;
    serde_json::from_str(&json).map_err(|_| "headers are not valid JSON".to_string())
}

/// Convert every legacy sealed Bearer token into an `Authorization` header and clear `api_key`.
/// Returns the number of rows converted; a row whose token cannot be opened is left as is.
pub async fn convert_legacy_keys(conn: &mut PgConnection, secrets: &SecretBox) -> Result<usize> {
    let rows = raw::<_, McpServer>(
        &mut *conn,
        "SELECT * FROM mcp_server WHERE api_key IS NOT NULL AND headers IS NULL",
        vec![],
    )
    .await?;
    let mut converted = 0usize;
    for row in rows {
        let id = row.id.to_string();
        let Some(api_key) = row.api_key.as_ref() else {
            continue;
        };
        let token = match secrets.open(&id, &api_key.0) {
            Ok(token) => token,
            Err(_) => {
                tracing::warn!(id = %id, "legacy api key cannot be opened; left as is");
                continue;
            }
        };
        let headers = vec![Header {
            name: "Authorization".to_string(),
            value: format!("Bearer {token}"),
        }];
        let sealed = seal_headers(secrets, &id, &headers);
        sqlx::query(
            "UPDATE mcp_server SET headers = $2, api_key = NULL, updated_at = now() \
             WHERE id = $1 AND headers IS NULL",
        )
        .bind(&id)
        .bind(&sealed)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
        converted += 1;
    }
    Ok(converted)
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

fn bytes_value(bytes: Option<&[u8]>) -> SqlValue {
    match bytes {
        Some(bytes) => SqlValue::Bytes(bytes.to_vec()),
        None => SqlValue::NullBytes,
    }
}
