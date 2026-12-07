//! Learned links between entities ("runs_in", ...), same lifecycle as aliases (map.rs).
//!
//! Selectors, entity names and relation metadata come from models and admins, so every
//! dynamic value is bound, never spliced into SQL.

use basile_domain::memory::{EVICT_AFTER_MISSES, EntityKind, RelationKind, Signal};
use rango::{Error, Result};
use serde::Serialize;
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::db;

/// A learned relation joined to its endpoint entities.
#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
pub struct Relation {
    /// Primary key of the relation row.
    pub id: i64,
    /// Entity id on the "from" side.
    pub from_id: i64,
    /// Current name of the "from" entity.
    pub from_name: String,
    /// Current kind of the "from" entity.
    pub from_kind: String,
    /// Relation kind, stored as its stable string form.
    pub kind: String,
    /// Entity id on the "to" side.
    pub to_id: i64,
    /// Current name of the "to" entity.
    pub to_name: String,
    /// Current kind of the "to" entity.
    pub to_kind: String,
    /// How the relation was evidenced, stored as its stable string form.
    pub signal: String,
    /// Accumulated support weight.
    pub support: i64,
    /// Evidence row proving the relation, when one exists.
    pub evidence_id: Option<i64>,
    /// How the relation entered the store.
    pub origin: String,
    /// Lifecycle status: proposed, confirmed, or rejected.
    pub status: String,
    /// Consecutive misses; eviction happens at the domain threshold.
    pub misses_in_a_row: i64,
    /// Last time the relation was observed.
    #[serde(with = "time::serde::rfc3339")]
    pub last_seen_at: OffsetDateTime,
}

/// Input for recording a relation.
pub struct NewRelation<'a> {
    /// Endpoint on the "from" side; created if missing.
    pub from: (&'a str, EntityKind),
    /// Relation kind to record.
    pub kind: RelationKind,
    /// Endpoint on the "to" side; created if missing.
    pub to: (&'a str, EntityKind),
    /// Evidence signal for this observation.
    pub signal: Signal,
    /// Support added by this observation.
    pub support: i64,
    /// Evidence row for non-human signals.
    pub evidence_id: Option<i64>,
    /// Provenance label stored on the relation.
    pub origin: &'a str,
}

/// Outcome of recording a relation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recorded {
    /// A new relation row was created.
    Created(i64),
    /// An existing non-rejected relation was reinforced.
    Seen(i64),
    /// The fingerprint is rejected and must not be resurrected.
    Rejected,
    /// An endpoint name is already known under another kind, or both ends are the same entity.
    Conflict,
}

/// Record a relation, creating endpoint entities when missing.
///
/// Rejected fingerprints are terminal. Existing rows gain support; content evidence also resets
/// misses and refreshes `last_seen_at`. A self-relation or an endpoint already stored under
/// another kind is a `Conflict`; nothing is written.
pub async fn record(conn: &mut PgConnection, r: NewRelation<'_>) -> Result<Recorded> {
    let (from_id, from_kind) = ensure_entity(conn, r.from.0, r.from.1).await?;
    let (to_id, to_kind) = ensure_entity(conn, r.to.0, r.to.1).await?;

    if from_id == to_id || from_kind != r.from.1.as_str() || to_kind != r.to.1.as_str() {
        return Ok(Recorded::Conflict);
    }

    let created: Option<i64> = sqlx::query_scalar(
        "INSERT INTO entity_relation (
            from_entity_id, kind, to_entity_id, signal, support, evidence_id, origin,
            status, misses_in_a_row, last_seen_at, created_at, updated_at
         ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'proposed', 0, now(), now(), now())
         ON CONFLICT (from_entity_id, kind, to_entity_id) DO NOTHING
         RETURNING id",
    )
    .bind(from_id)
    .bind(r.kind.as_str())
    .bind(to_id)
    .bind(r.signal.as_str())
    .bind(r.support)
    .bind(r.evidence_id)
    .bind(r.origin)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)?;

    if let Some(id) = created {
        return Ok(Recorded::Created(id));
    }

    let existing: Option<(i64, String, String)> = sqlx::query_as(
        "SELECT id, status, signal
         FROM entity_relation
         WHERE from_entity_id = $1 AND kind = $2 AND to_entity_id = $3",
    )
    .bind(from_id)
    .bind(r.kind.as_str())
    .bind(to_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)?;

    // Only a concurrent delete of an endpoint entity empties this lookup.
    let Some((id, status, _signal)) = existing else {
        return Err(Error::abort("relation vanished while being recorded"));
    };

    if status == "rejected" {
        return Ok(Recorded::Rejected);
    }

    // Content evidence replaces a name guess only when a real evidence row is present;
    // this keeps the CHECK constraint satisfiable for content signals.
    sqlx::query(
        "UPDATE entity_relation
         SET support = support + $2,
             misses_in_a_row = CASE WHEN $3 = 'content' THEN 0 ELSE misses_in_a_row END,
             last_seen_at = CASE WHEN $3 = 'content' THEN now() ELSE last_seen_at END,
             updated_at = now(),
             signal = CASE
                 WHEN signal = 'name' AND $3 = 'content' AND $4::bigint IS NOT NULL
                 THEN 'content'
                 ELSE signal
             END,
             evidence_id = CASE
                 WHEN signal = 'name' AND $3 = 'content' AND $4::bigint IS NOT NULL
                 THEN $4::bigint
                 ELSE evidence_id
             END
         WHERE id = $1",
    )
    .bind(id)
    .bind(r.support)
    .bind(r.signal.as_str())
    .bind(r.evidence_id)
    .execute(&mut *conn)
    .await
    .map_err(db)?;

    Ok(Recorded::Seen(id))
}

/// Relations that are still usable, in a stable order.
pub async fn usable(conn: &mut PgConnection) -> Result<Vec<Relation>> {
    let sql = sqlx::AssertSqlSafe(format!(
        "{SELECT_RELATION} WHERE r.status <> 'rejected' AND r.misses_in_a_row < $1 \
         ORDER BY f.name, r.kind, t.name"
    ));

    sqlx::query_as::<_, Relation>(sql)
        .bind(EVICT_AFTER_MISSES)
        .fetch_all(&mut *conn)
        .await
        .map_err(db)
}

/// All relations, in the same stable order as `usable`.
pub async fn list(conn: &mut PgConnection) -> Result<Vec<Relation>> {
    let sql = sqlx::AssertSqlSafe(format!("{SELECT_RELATION} ORDER BY f.name, r.kind, t.name"));

    sqlx::query_as::<_, Relation>(sql)
        .fetch_all(&mut *conn)
        .await
        .map_err(db)
}

/// The model says a relation was wrong. A confirmed relation only takes a miss; any other becomes
/// rejected. Relations whose evidence came from outside `sources`, or already rejected, are
/// [`Forgot::Unknown`](crate::map::Forgot::Unknown).
pub async fn forget(
    conn: &mut PgConnection,
    id: i64,
    sources: &[String],
) -> Result<crate::map::Forgot> {
    let status: Option<String> = sqlx::query_scalar(
        "SELECT r.status FROM entity_relation r LEFT JOIN evidence e ON e.id = r.evidence_id \
             WHERE r.id = $1 AND (r.evidence_id IS NULL OR e.source = ANY($2)) FOR UPDATE OF r",
    )
    .bind(id)
    .bind(sources)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)?;

    match status.as_deref() {
        None | Some("rejected") => Ok(crate::map::Forgot::Unknown),
        Some("confirmed") => {
            sqlx::query(
                "UPDATE entity_relation SET misses_in_a_row = misses_in_a_row + 1, \
                 updated_at = now() WHERE id = $1",
            )
            .bind(id)
            .execute(&mut *conn)
            .await
            .map_err(db)?;
            Ok(crate::map::Forgot::Missed)
        }
        Some(_) => {
            set_status(conn, id, "rejected").await?;
            Ok(crate::map::Forgot::Rejected)
        }
    }
}

/// Relations still `proposed`.
pub async fn count_proposed(conn: &mut PgConnection) -> Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM entity_relation WHERE status = 'proposed'")
        .fetch_one(&mut *conn)
        .await
        .map_err(db)
}

/// Change a relation's status; confirming clears misses.
pub async fn set_status(conn: &mut PgConnection, id: i64, status: &str) -> Result<bool> {
    let changed = sqlx::query(
        "UPDATE entity_relation SET status = $2, updated_at = now(), \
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

/// Human correction of a relation's kind; confirms it and marks it manual.
///
/// A duplicate `(from, kind, to)` fingerprint is a unique violation surfaced by `db`.
pub async fn set_kind(conn: &mut PgConnection, id: i64, kind: RelationKind) -> Result<bool> {
    let changed = sqlx::query(
        "UPDATE entity_relation SET kind = $2, status = 'confirmed', origin = 'manual', \
         misses_in_a_row = 0, updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(kind.as_str())
    .execute(&mut *conn)
    .await
    .map_err(db)?
    .rows_affected();

    Ok(changed > 0)
}

/// Ensure an entity exists; returns its id and stored kind, which wins over `kind` for an
/// existing row.
async fn ensure_entity(
    conn: &mut PgConnection,
    name: &str,
    kind: EntityKind,
) -> Result<(i64, String)> {
    sqlx::query(
        "INSERT INTO entity (name, kind, created_at) VALUES ($1, $2, now())
         ON CONFLICT (name) DO NOTHING",
    )
    .bind(name)
    .bind(kind.as_str())
    .execute(&mut *conn)
    .await
    .map_err(db)?;

    let (id, stored_kind) =
        sqlx::query_as::<_, (i64, String)>("SELECT id, kind FROM entity WHERE name = $1")
            .bind(name)
            .fetch_one(&mut *conn)
            .await
            .map_err(db)?;

    Ok((id, stored_kind))
}

const SELECT_RELATION: &str = "SELECT r.id, f.id AS from_id, f.name AS from_name, \
     f.kind AS from_kind, r.kind, t.id AS to_id, t.name AS to_name, t.kind AS to_kind, \
     r.signal, r.support, r.evidence_id, r.origin, r.status, r.misses_in_a_row, \
     r.last_seen_at FROM entity_relation r JOIN entity f ON f.id = r.from_entity_id \
     JOIN entity t ON t.id = r.to_entity_id";
