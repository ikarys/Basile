//! Leads (hypotheses of a case) and the evidence weighed for or against them.
//! The store does not validate; callers pass checked values.

use basile_domain::investigation::{EvidenceFact, LeadStatus, Origin, Stance, Strength};
use rango::prelude::*;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::cases::scrub;
use crate::db;
pub use crate::models::{Lead, LeadLink};

/// Add a lead and return its id. `created_by` is set for human leads.
pub async fn create(
    conn: &mut PgConnection,
    case_id: Uuid,
    title: &str,
    origin: Origin,
    created_by: Option<Uuid>,
) -> Result<i64> {
    sqlx::query_scalar::<_, i64>(
        "INSERT INTO lead (case_id, title, origin, created_by, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, now(), now()) RETURNING id",
    )
    .bind(case_id)
    .bind(scrub(title))
    .bind(origin.as_str())
    .bind(created_by)
    .fetch_one(&mut *conn)
    .await
    .map_err(db)
}

/// Leads of a case, by id.
pub async fn for_case(conn: &mut PgConnection, case_id: Uuid) -> Result<Vec<Lead>> {
    raw::<_, Lead>(
        conn,
        "SELECT * FROM lead WHERE case_id = $1 ORDER BY id",
        vec![SqlValue::Uuid(case_id)],
    )
    .await
}

/// One lead by id.
pub async fn get(conn: &mut PgConnection, id: i64) -> Result<Option<Lead>> {
    let rows = raw::<_, Lead>(
        conn,
        "SELECT * FROM lead WHERE id = $1",
        vec![SqlValue::BigInt(id)],
    )
    .await?;
    Ok(rows.into_iter().next())
}

/// Every evidence link of the leads of a case.
pub async fn links_for_case(conn: &mut PgConnection, case_id: Uuid) -> Result<Vec<LeadLink>> {
    raw::<_, LeadLink>(
        conn,
        "SELECT k.* FROM lead_link k JOIN lead l ON l.id = k.lead_id \
         WHERE l.case_id = $1 ORDER BY k.lead_id, k.evidence_id",
        vec![SqlValue::Uuid(case_id)],
    )
    .await
}

/// Weigh evidence for or against a lead; linking the same pair again replaces stance and strength.
pub async fn link(
    conn: &mut PgConnection,
    lead_id: i64,
    evidence_id: i64,
    stance: Stance,
    strength: Strength,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO lead_link (lead_id, evidence_id, stance, strength, created_at) \
         VALUES ($1, $2, $3, $4, now()) \
         ON CONFLICT (lead_id, evidence_id) DO UPDATE \
         SET stance = EXCLUDED.stance, strength = EXCLUDED.strength",
    )
    .bind(lead_id)
    .bind(evidence_id)
    .bind(stance.as_str())
    .bind(strength.as_str())
    .execute(&mut *conn)
    .await
    .map(|_| ())
    .map_err(db)
}

/// Set a lead's status and the reason for it.
pub async fn set_status(
    conn: &mut PgConnection,
    id: i64,
    status: LeadStatus,
    reason: Option<&str>,
) -> Result<()> {
    sqlx::query("UPDATE lead SET status = $2, reason = $3, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(status.as_str())
        .bind(reason.map(scrub))
        .execute(&mut *conn)
        .await
        .map(|_| ())
        .map_err(db)
}

/// Admission, source and unverified-map flag of every evidence row of a case, without the raw
/// output.
pub async fn evidence_facts(conn: &mut PgConnection, case_id: Uuid) -> Result<Vec<EvidenceFact>> {
    let rows = sqlx::query_as::<_, (i64, String, String, bool)>(
        "SELECT id, admission, source, via_unverified FROM evidence WHERE case_id = $1 ORDER BY id",
    )
    .bind(case_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    Ok(rows
        .into_iter()
        .map(|(id, admission, source, via_unverified)| EvidenceFact {
            id,
            admitted: admission == "admitted",
            source,
            via_unverified,
        })
        .collect())
}
