//! OAuth connections of MCP sources: the registered client, connects in progress and tokens.
//! Every secret is `secret_box` ciphertext bound to its row, so a value copied onto another row
//! does not open. Tokens are opaque JSON here; the server gives them their meaning.

use rango::prelude::*;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::db;
pub use crate::models::{McpOauthState, McpOauthToken};
use crate::secret_box::SecretBox;

/// How long a connect may take between start and callback.
pub const STATE_TTL_MINUTES: i32 = 10;

/// The client Basile registered at the source's authorization server.
#[derive(Clone, Serialize, Deserialize)]
pub struct OAuthClient {
    pub client_id: String,
    pub client_secret: Option<String>,
    pub scopes: Vec<String>,
}

impl std::fmt::Debug for OAuthClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthClient")
            .field("client_id", &self.client_id)
            .field("scopes", &self.scopes)
            .finish_non_exhaustive()
    }
}

fn client_label(source: &str) -> String {
    format!("mcp_oauth_client/{source}")
}

fn token_label(source: &str, user: Option<Uuid>) -> String {
    match user {
        Some(user) => format!("mcp_oauth_token/{source}/{user}"),
        None => format!("mcp_oauth_token/{source}/source"),
    }
}

fn state_label(state_hash: &str) -> String {
    format!("mcp_oauth_state/{state_hash}")
}

fn user_value(user: Option<Uuid>) -> SqlValue {
    user.map_or(SqlValue::NullUuid, SqlValue::Uuid)
}

/// The registered client of a source, `None` when none is stored or it does not open.
pub async fn client(
    conn: &mut PgConnection,
    secrets: &SecretBox,
    source: &str,
) -> Result<Option<OAuthClient>> {
    let sealed: Option<Option<Vec<u8>>> =
        sqlx::query_scalar("SELECT oauth_client FROM mcp_server WHERE id = $1")
            .bind(source)
            .fetch_optional(&mut *conn)
            .await
            .map_err(db)?;
    Ok(sealed.flatten().and_then(|bytes| {
        let json = secrets.open(&client_label(source), &bytes).ok()?;
        serde_json::from_str(&json).ok()
    }))
}

/// Store the registered client of a source.
pub async fn set_client(
    conn: &mut PgConnection,
    secrets: &SecretBox,
    source: &str,
    client: &OAuthClient,
) -> Result<()> {
    let json = serde_json::to_string(client).expect("a client always serializes");
    sqlx::query("UPDATE mcp_server SET oauth_client = $2 WHERE id = $1")
        .bind(source)
        .bind(secrets.seal(&client_label(source), &json))
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    Ok(())
}

/// A connect in progress, as `take_state` returns it.
pub struct PendingConnect {
    pub source_id: String,
    pub owner: Option<Uuid>,
    pub started_by: Uuid,
    /// rmcp's `StoredAuthorizationState` as JSON.
    pub pkce: String,
    pub return_to: String,
}

/// Record a connect; `state_hash` is the SHA-256 hex of the OAuth `state`. Expired connects are
/// swept on the way.
pub async fn insert_state(
    conn: &mut PgConnection,
    secrets: &SecretBox,
    state_hash: &str,
    pending: &PendingConnect,
) -> Result<()> {
    sqlx::query("DELETE FROM mcp_oauth_state WHERE created_at < now() - make_interval(mins => $1)")
        .bind(STATE_TTL_MINUTES)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    raw::<_, McpOauthState>(
        &mut *conn,
        "INSERT INTO mcp_oauth_state \
         (state_hash, source_id, owner, started_by, pkce, return_to, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, now()) RETURNING *",
        vec![
            SqlValue::Text(state_hash.to_string()),
            SqlValue::Text(pending.source_id.clone()),
            user_value(pending.owner),
            SqlValue::Uuid(pending.started_by),
            SqlValue::Bytes(secrets.seal(&state_label(state_hash), &pending.pkce)),
            SqlValue::Text(pending.return_to.clone()),
        ],
    )
    .await?;
    Ok(())
}

/// Take a connect: delete it and return it when it is younger than the TTL. A state is thus
/// used at most once, whatever replica the callback lands on.
pub async fn take_state(
    conn: &mut PgConnection,
    secrets: &SecretBox,
    state_hash: &str,
) -> Result<Option<PendingConnect>> {
    let rows = raw::<_, McpOauthState>(
        &mut *conn,
        "DELETE FROM mcp_oauth_state WHERE state_hash = $1 RETURNING *",
        vec![SqlValue::Text(state_hash.to_string())],
    )
    .await?;
    let Some(row) = rows.into_iter().next() else {
        return Ok(None);
    };
    let age = time::OffsetDateTime::now_utc() - row.created_at.0;
    if age > time::Duration::minutes(i64::from(STATE_TTL_MINUTES)) {
        return Ok(None);
    }
    let Ok(pkce) = secrets.open(&state_label(state_hash), &row.pkce.0) else {
        return Ok(None);
    };
    Ok(Some(PendingConnect {
        source_id: row.source_id.to_string(),
        owner: row.owner.as_ref().map(|u| u.0),
        started_by: row.started_by.0,
        pkce,
        return_to: row.return_to.to_string(),
    }))
}

/// The credentials JSON of an owner (`None`: the source token), unless absent, unopenable or
/// waiting for a reconnect.
pub async fn token(
    conn: &mut PgConnection,
    secrets: &SecretBox,
    source: &str,
    user: Option<Uuid>,
) -> Result<Option<String>> {
    let sealed: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT credentials FROM mcp_oauth_token \
         WHERE source_id = $1 AND user_id IS NOT DISTINCT FROM $2 AND NOT needs_reconnect",
    )
    .bind(source)
    .bind(user)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)?;
    Ok(sealed.and_then(|bytes| secrets.open(&token_label(source, user), &bytes).ok()))
}

/// Store an owner's credentials JSON and clear `needs_reconnect`. `connected_by` is set on a
/// connect and `None` on a refresh, which keeps who connected and when.
pub async fn save_token(
    conn: &mut PgConnection,
    secrets: &SecretBox,
    source: &str,
    user: Option<Uuid>,
    credentials: &str,
    connected_by: Option<Uuid>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO mcp_oauth_token \
         (id, source_id, user_id, credentials, connected_by, connected_at, needs_reconnect) \
         VALUES ($1, $2, $3, $4, $5, now(), false) \
         ON CONFLICT ON CONSTRAINT mcp_oauth_token_source_user_key DO UPDATE \
         SET credentials = EXCLUDED.credentials, needs_reconnect = false, \
             connected_by = COALESCE(EXCLUDED.connected_by, mcp_oauth_token.connected_by), \
             connected_at = CASE WHEN EXCLUDED.connected_by IS NULL \
                 THEN mcp_oauth_token.connected_at ELSE now() END",
    )
    .bind(Uuid::new_v4())
    .bind(source)
    .bind(user)
    .bind(secrets.seal(&token_label(source, user), credentials))
    .bind(connected_by)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    Ok(())
}

/// Delete an owner's token; `false` when there was none.
pub async fn delete_token(
    conn: &mut PgConnection,
    source: &str,
    user: Option<Uuid>,
) -> Result<bool> {
    let done = sqlx::query(
        "DELETE FROM mcp_oauth_token WHERE source_id = $1 AND user_id IS NOT DISTINCT FROM $2",
    )
    .bind(source)
    .bind(user)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    Ok(done.rows_affected() > 0)
}

/// Mark an owner's token as rejected by the authorization server.
pub async fn mark_needs_reconnect(
    conn: &mut PgConnection,
    source: &str,
    user: Option<Uuid>,
) -> Result<()> {
    sqlx::query(
        "UPDATE mcp_oauth_token SET needs_reconnect = true \
         WHERE source_id = $1 AND user_id IS NOT DISTINCT FROM $2",
    )
    .bind(source)
    .bind(user)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    Ok(())
}

/// Serialize refreshes of one owner's token across replicas: a transaction-scoped advisory lock
/// held until the returned transaction ends (committed or dropped).
pub async fn lock_refresh(
    pool: &crate::PgPool,
    source: &str,
    user: Option<Uuid>,
) -> Result<RangoTransaction<'static>> {
    let mut tx = crate::begin(pool).await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(token_label(source, user))
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    Ok(tx)
}

/// What the UI shows of one token; never the token itself.
#[derive(Clone, Debug, Serialize)]
pub struct TokenStatus {
    pub source_id: String,
    /// `None` for the source token.
    pub user_id: Option<Uuid>,
    pub connected_by: Option<String>,
    pub connected_at: time::OffsetDateTime,
    pub needs_reconnect: bool,
}

type StatusRow = (
    String,
    Option<Uuid>,
    Option<String>,
    time::OffsetDateTime,
    bool,
);

/// The source tokens and `user`'s own tokens, every source.
pub async fn statuses(conn: &mut PgConnection, user: Uuid) -> Result<Vec<TokenStatus>> {
    let rows: Vec<StatusRow> = sqlx::query_as(
        "SELECT t.source_id, t.user_id, u.name, t.connected_at, t.needs_reconnect \
             FROM mcp_oauth_token t LEFT JOIN app_user u ON u.id = t.connected_by \
             WHERE t.user_id IS NULL OR t.user_id = $1 ORDER BY t.source_id",
    )
    .bind(user)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    Ok(rows
        .into_iter()
        .map(
            |(source_id, user_id, connected_by, connected_at, needs_reconnect)| TokenStatus {
                source_id,
                user_id,
                connected_by,
                connected_at,
                needs_reconnect,
            },
        )
        .collect())
}
