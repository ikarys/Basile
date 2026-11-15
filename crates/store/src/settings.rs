//! Stored overrides of the tunable platform settings. Callers pass values already checked
//! against `basile_domain::settings`; the store does not validate.

use basile_domain::settings::Settings;
use rango::Result;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::db;

/// Effective settings: defaults overlaid with the stored rows.
pub async fn load(conn: &mut PgConnection) -> Result<Settings> {
    Ok(Settings::from_rows(&rows(conn).await?))
}

/// Every stored `(key, value)` row.
pub async fn rows(conn: &mut PgConnection) -> Result<Vec<(String, i64)>> {
    sqlx::query_as("SELECT key, value FROM platform_setting ORDER BY key")
        .fetch_all(conn)
        .await
        .map_err(db)
}

/// Store `value` for `key`, last write wins. Returns the previous stored value.
pub async fn set(conn: &mut PgConnection, key: &str, value: i64, by: Uuid) -> Result<Option<i64>> {
    // The CTE reads the snapshot before the upsert; two concurrent writers both succeed on the
    // single row, only the reported previous value may be stale.
    sqlx::query_scalar(
        "WITH old AS (SELECT value FROM platform_setting WHERE key = $1), \
         up AS (INSERT INTO platform_setting (key, value, updated_by, updated_at) \
                VALUES ($1, $2, $3, now()) ON CONFLICT (key) DO UPDATE SET \
                value = EXCLUDED.value, updated_by = EXCLUDED.updated_by, updated_at = now() \
                RETURNING 1) \
         SELECT (SELECT value FROM old) FROM up",
    )
    .bind(key)
    .bind(value)
    .bind(by)
    .fetch_one(conn)
    .await
    .map_err(db)
}

/// Who last stored a value for `key`; `None` when it has no stored value.
pub async fn updated_by(conn: &mut PgConnection, key: &str) -> Result<Option<Uuid>> {
    let by: Option<Option<Uuid>> =
        sqlx::query_scalar("SELECT updated_by FROM platform_setting WHERE key = $1")
            .bind(key)
            .fetch_optional(conn)
            .await
            .map_err(db)?;
    Ok(by.flatten())
}

/// Delete the override of `key`, returning the value it had.
pub async fn reset(conn: &mut PgConnection, key: &str) -> Result<Option<i64>> {
    sqlx::query_scalar("DELETE FROM platform_setting WHERE key = $1 RETURNING value")
        .bind(key)
        .fetch_optional(conn)
        .await
        .map_err(db)
}
