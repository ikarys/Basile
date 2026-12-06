use rango::prelude::*;
use sqlx::{Connection, PgConnection};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::db;
use crate::models::AppUser;
use crate::sessions::{hash_token, random_hex};

/// How long a set-password token (new account or reset) stays valid.
const SET_TOKEN_TTL: Duration = Duration::days(7);

/// A local account as listed to administrators; never carries the hash.
#[derive(Clone, Debug)]
pub struct LocalUser {
    pub user_id: Uuid,
    pub username: String,
    pub name: String,
    pub email: Option<String>,
    pub platform_admin: bool,
    pub has_password: bool,
}

/// The username of a local account, or `None` when the user has no local credential.
pub async fn username(conn: &mut PgConnection, user_id: Uuid) -> Result<Option<String>> {
    sqlx::query_scalar("SELECT username FROM local_credential WHERE user_id = $1")
        .bind(user_id)
        .fetch_optional(&mut *conn)
        .await
        .map_err(db)
}

/// What [`delete`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeleteOutcome {
    Deleted,
    /// No local credential for this user; OIDC users are never deleted here.
    NotFound,
    /// The user opened investigations, which are kept as history.
    HasCases,
}

/// Delete a local account. Sessions, credential and team memberships go with the user row
/// (ON DELETE CASCADE); cases do not (RESTRICT), so an author is refused rather than erasing history.
pub async fn delete(conn: &mut PgConnection, user_id: Uuid) -> Result<DeleteOutcome> {
    if username(conn, user_id).await?.is_none() {
        return Ok(DeleteOutcome::NotFound);
    }
    let has_cases: bool =
        sqlx::query_scalar(r#"SELECT EXISTS (SELECT 1 FROM "case" WHERE created_by = $1)"#)
            .bind(user_id)
            .fetch_one(&mut *conn)
            .await
            .map_err(db)?;
    if has_cases {
        return Ok(DeleteOutcome::HasCases);
    }
    sqlx::query("DELETE FROM app_user WHERE id = $1")
        .bind(user_id)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    Ok(DeleteOutcome::Deleted)
}

/// Create a local account without a password. Returns the user and a
/// single-use raw token that lets them set one; only its hash is stored.
/// A taken username fails with [`Error::UniqueViolation`].
pub async fn create(
    conn: &mut PgConnection,
    username: &str,
    name: &str,
    email: Option<&str>,
    platform_admin: bool,
) -> Result<(AppUser, String)> {
    let token = random_hex(32);
    let mut tx = conn.begin().await.map_err(db)?;
    let email_value = match email {
        Some(email) => SqlValue::Text(email.to_string()),
        None => SqlValue::NullText,
    };
    let rows = raw::<_, AppUser>(
        &mut *tx,
        "INSERT INTO app_user (id, subject, email, name, created_at, last_login_at) \
         VALUES ($1, $2, $3, $4, now(), now()) RETURNING *",
        vec![
            SqlValue::Uuid(Uuid::new_v4()),
            SqlValue::Text(format!("local:{username}")),
            email_value,
            SqlValue::Text(name.to_string()),
        ],
    )
    .await?;
    let user = rows
        .into_iter()
        .next()
        .ok_or_else(|| Error::abort("local account insert returned no row"))?;
    sqlx::query(
        "INSERT INTO local_credential \
         (user_id, username, platform_admin, set_token_hash, set_token_expires_at) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(user.id.0)
    .bind(username)
    .bind(platform_admin)
    .bind(hash_token(&token))
    .bind(OffsetDateTime::now_utc() + SET_TOKEN_TTL)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok((user, token))
}

/// Issue a fresh single-use set-password token for an account and clear its
/// password, so the old one stops working at once and login stays closed until
/// the token is consumed.
pub async fn reset_link(conn: &mut PgConnection, user_id: Uuid) -> Result<String> {
    let token = random_hex(32);
    let done = sqlx::query(
        "UPDATE local_credential SET set_token_hash = $2, set_token_expires_at = $3, \
         password_hash = NULL WHERE user_id = $1",
    )
    .bind(user_id)
    .bind(hash_token(&token))
    .bind(OffsetDateTime::now_utc() + SET_TOKEN_TTL)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    if done.rows_affected() == 0 {
        return Err(Error::abort("no local account for this user"));
    }
    Ok(token)
}

/// Look up a login: user id, password hash (None until one is set) and the
/// platform-admin flag.
pub async fn credential(
    conn: &mut PgConnection,
    username: &str,
) -> Result<Option<(Uuid, Option<String>, bool)>> {
    sqlx::query_as(
        "SELECT user_id, password_hash, platform_admin FROM local_credential WHERE username = $1",
    )
    .bind(username)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)
}

/// Spend a set-password token: store `new_hash` and return the user id.
/// One UPDATE, so concurrent attempts cannot both succeed; unknown, spent and
/// expired tokens all give `None`.
pub async fn consume_set_token(
    conn: &mut PgConnection,
    token: &str,
    new_hash: &str,
) -> Result<Option<Uuid>> {
    sqlx::query_scalar(
        "UPDATE local_credential \
         SET password_hash = $2, set_token_hash = NULL, set_token_expires_at = NULL \
         WHERE set_token_hash = $1 AND set_token_expires_at > now() \
         RETURNING user_id",
    )
    .bind(hash_token(token))
    .bind(new_hash)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)
}

/// Lock a live set-password token (unspent, unexpired) for the rest of the transaction and
/// return its user. Lets a caller refuse a junk token before doing any expensive work, and
/// guarantees the later [`consume_set_token`] in the same transaction finds it.
pub async fn lock_set_token(conn: &mut PgConnection, token: &str) -> Result<Option<Uuid>> {
    sqlx::query_scalar(
        "SELECT user_id FROM local_credential \
         WHERE set_token_hash = $1 AND set_token_expires_at > now() FOR UPDATE",
    )
    .bind(hash_token(token))
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)
}

/// Admit one login attempt against its throttle keys, atomically. Run it in a transaction: the
/// advisory locks serialise concurrent attempts per key, so parallel guesses cannot all pass
/// the count before any of them is recorded. When both keys are under their limits the attempt
/// is recorded on both and the id of the IP row is returned (the caller clears the user key and
/// calls [`forget_attempt`] with that id on success); otherwise nothing is recorded.
pub async fn admit_attempt(
    conn: &mut PgConnection,
    user_key: &str,
    ip_key: &str,
    since: OffsetDateTime,
    max_user: i64,
    max_ip: i64,
) -> Result<Option<i64>> {
    // A fixed order keeps two attempts that share both keys from deadlocking.
    let mut keys = [user_key, ip_key];
    keys.sort_unstable();
    for key in keys {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(key)
            .execute(&mut *conn)
            .await
            .map_err(db)?;
    }
    if recent_failures(conn, user_key, since).await? >= max_user
        || recent_failures(conn, ip_key, since).await? >= max_ip
    {
        return Ok(None);
    }
    record_failure(conn, user_key).await?;
    let id = sqlx::query_scalar(
        "INSERT INTO login_failure (key, failed_at) VALUES ($1, now()) RETURNING id",
    )
    .bind(ip_key)
    .fetch_one(&mut *conn)
    .await
    .map_err(db)?;
    Ok(Some(id))
}

/// Drop one attempt row by the id [`admit_attempt`] returned, so a successful login does not
/// spend the IP budget while other attempts from the same address still count.
pub async fn forget_attempt(conn: &mut PgConnection, id: i64) -> Result<()> {
    sqlx::query("DELETE FROM login_failure WHERE id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    Ok(())
}

/// Record a failed login for a throttle key (for example username plus IP).
pub async fn record_failure(conn: &mut PgConnection, key: &str) -> Result<()> {
    sqlx::query("INSERT INTO login_failure (key, failed_at) VALUES ($1, now())")
        .bind(key)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    Ok(())
}

/// Failed logins for a key since a point in time.
pub async fn recent_failures(
    conn: &mut PgConnection,
    key: &str,
    since: OffsetDateTime,
) -> Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM login_failure WHERE key = $1 AND failed_at >= $2")
        .bind(key)
        .bind(since)
        .fetch_one(&mut *conn)
        .await
        .map_err(db)
}

/// Forget the failures of a key, after a successful login.
pub async fn clear_failures(conn: &mut PgConnection, key: &str) -> Result<()> {
    sqlx::query("DELETE FROM login_failure WHERE key = $1")
        .bind(key)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    Ok(())
}

/// Delete failures recorded before `cutoff`; returns how many rows went.
pub async fn purge_failures(conn: &mut PgConnection, cutoff: OffsetDateTime) -> Result<u64> {
    let done = sqlx::query("DELETE FROM login_failure WHERE failed_at < $1")
        .bind(cutoff)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    Ok(done.rows_affected())
}

/// All local accounts, by username.
pub async fn list(conn: &mut PgConnection) -> Result<Vec<LocalUser>> {
    let rows = sqlx::query_as::<_, (Uuid, String, String, Option<String>, bool, bool)>(
        "SELECT c.user_id, c.username, u.name, u.email, c.platform_admin, \
         c.password_hash IS NOT NULL \
         FROM local_credential c JOIN app_user u ON u.id = c.user_id ORDER BY c.username",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    Ok(rows
        .into_iter()
        .map(
            |(user_id, username, name, email, platform_admin, has_password)| LocalUser {
                user_id,
                username,
                name,
                email,
                platform_admin,
                has_password,
            },
        )
        .collect())
}
