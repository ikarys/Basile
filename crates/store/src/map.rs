//! The environment map: entities, how each source names them (aliases), and per-source notes.
//!
//! Everything here is platform-wide. Selectors, entity names and notes come from models and
//! admins, so every value is bound, never spliced into SQL.

use basile_domain::memory::{self, EVICT_AFTER_MISSES, SEARCH_LIMIT};
use rango::Result;
use serde::Serialize;
use serde_json::Value;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::db;

/// One alias with its entity name. `case_id` comes from the evidence, for the proof link.
#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
pub struct Alias {
    pub id: i64,
    pub entity: String,
    pub kind: String,
    pub source: String,
    pub selector: String,
    pub origin: String,
    pub status: String,
    pub evidence_id: Option<i64>,
    pub case_id: Option<Uuid>,
    pub hits: i64,
    pub misses_in_a_row: i64,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_used_at: Option<OffsetDateTime>,
}

/// Free text on how to query one source.
#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
pub struct Note {
    pub source: String,
    pub body: String,
    pub origin: String,
    pub status: String,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// Result of [`store_alias`].
#[derive(Clone, Copy, Debug)]
pub struct Stored {
    pub alias_id: i64,
    /// False when the alias already existed; it is then left untouched.
    pub created: bool,
}

/// Outcome of [`forget`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Forgot {
    Rejected,
    /// A confirmed alias only gets a miss: a human validated it.
    Missed,
    /// No such alias for the caller's sources, or it is already rejected.
    Unknown,
}

// The dynamic SQL below only splices these constants; every value is bound.
const ALIAS_SELECT: &str = "SELECT a.id, e.name AS entity, e.kind, a.source, a.selector, \
     a.origin, a.status, a.evidence_id, ev.case_id, a.hits, a.misses_in_a_row, a.last_used_at \
     FROM entity_alias a JOIN entity e ON e.id = a.entity_id \
     LEFT JOIN evidence ev ON ev.id = a.evidence_id";

const ALIAS_ORDER: &str = "ORDER BY e.name, a.source, a.selector";

/// Escape LIKE wildcards so a query matches literally (with `ESCAPE '\'`).
pub(crate) fn like_escape(q: &str) -> String {
    q.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Store an alias, creating its entity if needed. An existing alias, rejected or not, is
/// returned untouched so a rejected correspondence is never resurrected.
#[allow(clippy::too_many_arguments)]
pub async fn store_alias(
    conn: &mut PgConnection,
    entity: &str,
    kind: &str,
    source: &str,
    selector: &str,
    origin: &str,
    status: &str,
    evidence_id: Option<i64>,
) -> Result<Stored> {
    sqlx::query(
        "INSERT INTO entity (name, kind, created_at) VALUES ($1, $2, now()) \
         ON CONFLICT (name) DO NOTHING",
    )
    .bind(entity)
    .bind(kind)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    let entity_id: i64 = sqlx::query_scalar("SELECT id FROM entity WHERE name = $1")
        .bind(entity)
        .fetch_one(&mut *conn)
        .await
        .map_err(db)?;
    let inserted: Option<i64> = sqlx::query_scalar(
        "INSERT INTO entity_alias (entity_id, source, selector, origin, status, evidence_id, \
         created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, now(), now()) \
         ON CONFLICT (entity_id, source, selector) DO NOTHING RETURNING id",
    )
    .bind(entity_id)
    .bind(source)
    .bind(selector)
    .bind(origin)
    .bind(status)
    .bind(evidence_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)?;
    if let Some(alias_id) = inserted {
        return Ok(Stored {
            alias_id,
            created: true,
        });
    }
    let alias_id = sqlx::query_scalar(
        "SELECT id FROM entity_alias WHERE entity_id = $1 AND source = $2 AND selector = $3",
    )
    .bind(entity_id)
    .bind(source)
    .bind(selector)
    .fetch_one(&mut *conn)
    .await
    .map_err(db)?;
    Ok(Stored {
        alias_id,
        created: false,
    })
}

/// Discovered aliases whose proof is evidence of `case_id`: what one discovery run stored, which
/// bounds the run's total however many calls it makes.
pub async fn discovered_in_case(conn: &mut PgConnection, case_id: Uuid) -> Result<usize> {
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM entity_alias a JOIN evidence ev ON ev.id = a.evidence_id \
         WHERE ev.case_id = $1 AND a.origin = 'discovered'",
    )
    .bind(case_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(db)?;
    Ok(usize::try_from(count).unwrap_or(usize::MAX))
}

/// Aliases the model may see: not rejected, not evicted, from one of `sources`.
pub async fn usable(conn: &mut PgConnection, sources: &[String]) -> Result<Vec<Alias>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{ALIAS_SELECT} WHERE a.source = ANY($1) AND a.status <> 'rejected' \
         AND a.misses_in_a_row < $2 {ALIAS_ORDER}"
    )))
    .bind(sources)
    .bind(EVICT_AFTER_MISSES)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)
}

/// Notes of `sources` that are not rejected, ordered by source.
pub async fn notes(conn: &mut PgConnection, sources: &[String]) -> Result<Vec<Note>> {
    sqlx::query_as(
        "SELECT source, body, origin, status, updated_at FROM source_note \
         WHERE source = ANY($1) AND status <> 'rejected' ORDER BY source",
    )
    .bind(sources)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)
}

/// Case-insensitive substring search over usable aliases (entity name, selector) and notes
/// (body) of `sources`; at most [`SEARCH_LIMIT`] aliases.
pub async fn search(
    conn: &mut PgConnection,
    sources: &[String],
    query: &str,
) -> Result<(Vec<Alias>, Vec<Note>)> {
    let pattern = like_escape(query);
    let aliases = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{ALIAS_SELECT} WHERE a.source = ANY($1) AND a.status <> 'rejected' \
         AND a.misses_in_a_row < $2 \
         AND (e.name ILIKE '%' || $3 || '%' ESCAPE '\\' \
              OR a.selector ILIKE '%' || $3 || '%' ESCAPE '\\') \
         {ALIAS_ORDER} LIMIT $4"
    )))
    .bind(sources)
    .bind(EVICT_AFTER_MISSES)
    .bind(&pattern)
    .bind(SEARCH_LIMIT as i64)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    let found_notes = sqlx::query_as(
        "SELECT source, body, origin, status, updated_at FROM source_note \
         WHERE source = ANY($1) AND status <> 'rejected' \
         AND body ILIKE '%' || $2 || '%' ESCAPE '\\' ORDER BY source",
    )
    .bind(sources)
    .bind(&pattern)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    Ok((aliases, found_notes))
}

/// Count one MCP call against the usable aliases of `source` whose selector the call's
/// `arguments` contain: a success is a hit, anything else a miss.
pub async fn record_use(
    conn: &mut PgConnection,
    source: &str,
    arguments: &Value,
    success: bool,
) -> Result<()> {
    let used: Vec<i64> = usable(conn, &[source.to_string()])
        .await?
        .into_iter()
        .filter(|a| memory::selector_used(&a.selector, arguments))
        .map(|a| a.id)
        .collect();
    if used.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "UPDATE entity_alias SET \
         hits = hits + CASE WHEN $2 THEN 1 ELSE 0 END, \
         misses_in_a_row = CASE WHEN $2 THEN 0 ELSE misses_in_a_row + 1 END, \
         last_used_at = now() WHERE id = ANY($1)",
    )
    .bind(&used)
    .bind(success)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    Ok(())
}

/// The model says an alias was wrong. A confirmed alias only takes a miss; any other becomes
/// rejected. Aliases outside `sources`, or already rejected, are [`Forgot::Unknown`].
pub async fn forget(conn: &mut PgConnection, alias_id: i64, sources: &[String]) -> Result<Forgot> {
    let status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM entity_alias WHERE id = $1 AND source = ANY($2) FOR UPDATE",
    )
    .bind(alias_id)
    .bind(sources)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)?;
    match status.as_deref() {
        None | Some("rejected") => Ok(Forgot::Unknown),
        Some("confirmed") => {
            sqlx::query(
                "UPDATE entity_alias SET misses_in_a_row = misses_in_a_row + 1, \
                 updated_at = now() WHERE id = $1",
            )
            .bind(alias_id)
            .execute(&mut *conn)
            .await
            .map_err(db)?;
            Ok(Forgot::Missed)
        }
        Some(_) => {
            set_status(conn, alias_id, "rejected").await?;
            Ok(Forgot::Rejected)
        }
    }
}

/// Admin listing, no limit. Filters are optional; `q` matches like [`search`].
pub async fn list(
    conn: &mut PgConnection,
    source: Option<&str>,
    origin: Option<&str>,
    status: Option<&str>,
    q: Option<&str>,
) -> Result<Vec<Alias>> {
    let pattern = q.map(like_escape);
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{ALIAS_SELECT} WHERE ($1::text IS NULL OR a.source = $1) \
         AND ($2::text IS NULL OR a.origin = $2) AND ($3::text IS NULL OR a.status = $3) \
         AND ($4::text IS NULL OR e.name ILIKE '%' || $4 || '%' ESCAPE '\\' \
              OR a.selector ILIKE '%' || $4 || '%' ESCAPE '\\') {ALIAS_ORDER}"
    )))
    .bind(source)
    .bind(origin)
    .bind(status)
    .bind(pattern)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)
}

/// Set an alias status; confirming also clears its miss streak. False when the id is unknown.
pub async fn set_status(conn: &mut PgConnection, id: i64, status: &str) -> Result<bool> {
    let changed = sqlx::query(
        "UPDATE entity_alias SET status = $2, updated_at = now(), \
         misses_in_a_row = CASE WHEN $2 = 'confirmed' THEN 0 ELSE misses_in_a_row END \
         WHERE id = $1",
    )
    .bind(id)
    .bind(status)
    .execute(&mut *conn)
    .await
    .map_err(db)?
    .rows_affected();
    Ok(changed > 0)
}

/// Confirm the `proposed` aliases of `source` among `ids`; one that was rejected, corrected or
/// belongs to another source is left alone. Returns how many changed.
pub async fn confirm_proposed(conn: &mut PgConnection, source: &str, ids: &[i64]) -> Result<u64> {
    Ok(sqlx::query(
        "UPDATE entity_alias SET status = 'confirmed', updated_at = now(), misses_in_a_row = 0 \
         WHERE id = ANY($1) AND source = $2 AND status = 'proposed'",
    )
    .bind(ids)
    .bind(source)
    .execute(&mut *conn)
    .await
    .map_err(db)?
    .rows_affected())
}

/// Proposed aliases per source, sources with none left out.
pub async fn pending_aliases(conn: &mut PgConnection) -> Result<Vec<(String, i64)>> {
    sqlx::query_as(
        "SELECT source, count(*) FROM entity_alias WHERE status = 'proposed' \
         GROUP BY source ORDER BY source",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db)
}

/// Sources whose note is still `proposed`.
pub async fn pending_notes(conn: &mut PgConnection) -> Result<Vec<String>> {
    sqlx::query_scalar("SELECT source FROM source_note WHERE status = 'proposed' ORDER BY source")
        .fetch_all(&mut *conn)
        .await
        .map_err(db)
}

/// Replace an alias selector by hand: confirmed, manual, miss streak cleared. A selector that
/// the entity already has for that source is a unique violation.
pub async fn correct(conn: &mut PgConnection, id: i64, selector: &str) -> Result<bool> {
    let changed = sqlx::query(
        "UPDATE entity_alias SET selector = $2, status = 'confirmed', origin = 'manual', \
         misses_in_a_row = 0, updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(selector)
    .execute(&mut *conn)
    .await
    .map_err(db)?
    .rows_affected();
    Ok(changed > 0)
}

/// Every note, for the admin page.
pub async fn all_notes(conn: &mut PgConnection) -> Result<Vec<Note>> {
    sqlx::query_as(
        "SELECT source, body, origin, status, updated_at FROM source_note ORDER BY source",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db)
}

/// Create or replace the note of a source.
pub async fn set_note(
    conn: &mut PgConnection,
    source: &str,
    body: &str,
    origin: &str,
    status: &str,
    updated_by: Option<Uuid>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO source_note (source, body, origin, status, updated_by, updated_at) \
         VALUES ($1, $2, $3, $4, $5, now()) ON CONFLICT (source) DO UPDATE SET \
         body = EXCLUDED.body, origin = EXCLUDED.origin, status = EXCLUDED.status, \
         updated_by = EXCLUDED.updated_by, updated_at = now()",
    )
    .bind(source)
    .bind(body)
    .bind(origin)
    .bind(status)
    .bind(updated_by)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    Ok(())
}

/// Set a note status. False when the source has no note.
pub async fn set_note_status(conn: &mut PgConnection, source: &str, status: &str) -> Result<bool> {
    let changed =
        sqlx::query("UPDATE source_note SET status = $2, updated_at = now() WHERE source = $1")
            .bind(source)
            .bind(status)
            .execute(&mut *conn)
            .await
            .map_err(db)?
            .rows_affected();
    Ok(changed > 0)
}

/// Store a discovered note as proposed. A confirmed or rejected note is a human decision and
/// stays as it is; a proposed one is refreshed.
pub async fn propose_note(conn: &mut PgConnection, source: &str, body: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO source_note (source, body, origin, status, updated_at) \
         VALUES ($1, $2, 'discovered', 'proposed', now()) ON CONFLICT (source) DO UPDATE SET \
         body = EXCLUDED.body, origin = 'discovered', updated_at = now() \
         WHERE source_note.status = 'proposed'",
    )
    .bind(source)
    .bind(body)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    Ok(())
}
