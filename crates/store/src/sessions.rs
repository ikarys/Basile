use basile_domain::Access;
use rand::RngCore;
use rango::prelude::*;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::models::Session;

pub(crate) fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

/// Hash a session token for storage.
pub fn hash_token(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    hex::encode(hasher.finalize())
}

/// Create a session and return the raw token.
pub async fn create(
    conn: &mut PgConnection,
    user_id: Uuid,
    access: &Access,
    ttl: time::Duration,
) -> Result<(String, Session)> {
    let token = random_hex(32);
    let csrf_token = random_hex(32);
    let token_hash = hash_token(&token);
    let now = OffsetDateTime::now_utc();

    let session = Session {
        id: FieldUuid::from(Uuid::new_v4()),
        token_hash: FieldVarchar::new(&token_hash)?,
        user_id: ForeignKey::new(user_id),
        access: FieldJson::from(
            serde_json::to_value(access).map_err(|e| Error::abort(e.to_string()))?,
        ),
        csrf_token: FieldVarchar::new(&csrf_token)?,
        created_at: FieldDateTime::from(now),
        expires_at: FieldDateTime::from(now + ttl),
    };

    let saved = insert(conn, session).await?;
    Ok((token, saved))
}

/// Find a session by raw token if it is not expired.
pub async fn find_valid(conn: &mut PgConnection, token: &str) -> Result<Option<Session>> {
    let rows = raw::<_, Session>(
        conn,
        "SELECT * FROM session WHERE token_hash = $1 AND expires_at > now()",
        vec![SqlValue::Text(hash_token(token))],
    )
    .await?;
    Ok(rows.into_iter().next())
}

/// Delete a session by raw token.
pub async fn delete(conn: &mut PgConnection, token: &str) -> Result<()> {
    raw_execute(
        conn,
        "DELETE FROM session WHERE token_hash = $1",
        vec![SqlValue::Text(hash_token(token))],
    )
    .await?;
    Ok(())
}

/// Delete expired sessions.
pub async fn purge_expired(conn: &mut PgConnection) -> Result<u64> {
    raw_execute(
        conn,
        "DELETE FROM session WHERE expires_at <= now()",
        vec![],
    )
    .await
}

/// Revoke every session of a user.
pub async fn delete_for_user(conn: &mut PgConnection, user_id: Uuid) -> Result<()> {
    raw_execute(
        conn,
        "DELETE FROM session WHERE user_id = $1",
        vec![SqlValue::Uuid(user_id)],
    )
    .await?;
    Ok(())
}

/// Revoke every session whose frozen access names the team, however the membership was granted.
pub async fn delete_for_team(conn: &mut PgConnection, team_id: Uuid) -> Result<()> {
    raw_execute(
        conn,
        "DELETE FROM session WHERE access -> 'memberships' \
         @> jsonb_build_array(jsonb_build_object('team_id', $1::text))",
        vec![SqlValue::Text(team_id.to_string())],
    )
    .await?;
    Ok(())
}
