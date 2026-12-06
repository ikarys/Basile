//! Shared cache of read-tool answers, keyed by the call (see `basile_precinct::cache::key`).
//! The key says nothing about who may call a tool: callers check access first, then look up.

use rango::prelude::*;
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use crate::db;

/// A cached answer: the redacted, capped text an evidence row would hold.
#[derive(Clone, Debug, PartialEq, sqlx::FromRow)]
pub struct Cached {
    pub raw: String,
    /// Length before the cap.
    pub raw_chars: i64,
    pub truncated: bool,
    pub fetched_at: OffsetDateTime,
}

/// The entry under `key`, unless it has expired.
pub async fn get(conn: &mut PgConnection, key: &str) -> Result<Option<Cached>> {
    sqlx::query_as::<_, Cached>(
        "SELECT raw, raw_chars, truncated, fetched_at FROM source_cache \
         WHERE key = $1 AND expires_at > now()",
    )
    .bind(key)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)
}

/// Store an answer for `ttl`, replacing any entry under `key`.
pub async fn put(
    conn: &mut PgConnection,
    key: &str,
    source: &str,
    tool: &str,
    c: &Cached,
    ttl: Duration,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO source_cache \
         (key, source, tool, raw, raw_chars, truncated, fetched_at, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, now() + make_interval(secs => $8)) \
         ON CONFLICT (key) DO UPDATE SET raw = EXCLUDED.raw, raw_chars = EXCLUDED.raw_chars, \
         truncated = EXCLUDED.truncated, fetched_at = EXCLUDED.fetched_at, \
         expires_at = EXCLUDED.expires_at",
    )
    .bind(key)
    .bind(source)
    .bind(tool)
    .bind(&c.raw)
    .bind(c.raw_chars)
    .bind(c.truncated)
    .bind(c.fetched_at)
    .bind(ttl.whole_seconds() as f64)
    .execute(&mut *conn)
    .await
    .map(|_| ())
    .map_err(db)
}

/// Delete expired entries; returns how many.
pub async fn purge(conn: &mut PgConnection) -> Result<u64> {
    sqlx::query("DELETE FROM source_cache WHERE expires_at <= now()")
        .execute(&mut *conn)
        .await
        .map(|r| r.rows_affected())
        .map_err(db)
}

/// Entries of one source, expired or not. For tests and diagnostics.
pub async fn count_for_source(conn: &mut PgConnection, source: &str) -> Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM source_cache WHERE source = $1")
        .bind(source)
        .fetch_one(&mut *conn)
        .await
        .map_err(db)
}
