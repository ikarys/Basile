//! Approval queue: proposals a human approves or rejects. Every dynamic value is bound.

use basile_domain::proposal::{ProposalKind, ProposalStatus};
use rango::Result;
use serde::Serialize;
use serde_json::Value;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::db;

// A macro, not a const, so each query stays a `&'static str` that sqlx accepts as audited SQL.
macro_rules! select {
    ($tail:literal) => {
        concat!(
            r#"
    SELECT
        p.id,
        p.kind,
        p.team_id,
        t.name AS team_name,
        p.case_id,
        p.run_id,
        p.payload,
        p.justification,
        p.status,
        p.decided_by,
        p.decided_at,
        p.created_at
    FROM "proposal" p
    LEFT JOIN "team" t ON t.id = p.team_id
"#,
            $tail
        )
    };
}

/// A stored proposal; the fingerprint stays internal.
#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
pub struct Proposal {
    pub id: Uuid,
    /// Stable string form of `ProposalKind`.
    pub kind: String,
    /// `None` for a platform-scoped proposal.
    pub team_id: Option<Uuid>,
    pub team_name: Option<String>,
    /// The case that produced it, while that case exists.
    pub case_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    /// Kind-specific body, validated in the domain before it was stored.
    pub payload: Value,
    /// Evidence ids the producer cited.
    pub justification: Vec<i64>,
    /// Stable string form of `ProposalStatus`.
    pub status: String,
    /// Subject of the human who decided.
    pub decided_by: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub decided_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Input for `propose`; `fingerprint` comes from the kind's domain type.
pub struct NewProposal<'a> {
    pub kind: ProposalKind,
    pub team_id: Option<Uuid>,
    pub case_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub fingerprint: &'a str,
    pub payload: Value,
    pub justification: &'a [i64],
}

/// Store a pending proposal; `None` when the same one was already proposed, approved or rejected in that scope.
pub async fn propose(conn: &mut PgConnection, new: NewProposal<'_>) -> Result<Option<Uuid>> {
    let id = Uuid::new_v4();

    sqlx::query_scalar::<_, Uuid>(
        r#"
            INSERT INTO "proposal" (
                "id",
                "kind",
                "team_id",
                "case_id",
                "run_id",
                "fingerprint",
                "payload",
                "justification"
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            ON CONFLICT ("team_id", "kind", "fingerprint") DO NOTHING
            RETURNING "id"
        "#,
    )
    .bind(id)
    .bind(new.kind.as_str())
    .bind(new.team_id)
    .bind(new.case_id)
    .bind(new.run_id)
    .bind(new.fingerprint)
    .bind(&new.payload)
    .bind(new.justification)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)
}

/// Proposals of `team_ids`, plus platform-scoped ones (team NULL) when `platform` is true, newest first.
pub async fn list(
    conn: &mut PgConnection,
    team_ids: &[Uuid],
    platform: bool,
    status: Option<&str>,
    case_id: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Proposal>> {
    sqlx::query_as::<_, Proposal>(select!(
        "WHERE (p.team_id = ANY($1) OR ($2 AND p.team_id IS NULL))
           AND ($3::text IS NULL OR p.status = $3)
           AND ($4::uuid IS NULL OR p.case_id = $4)
         ORDER BY p.created_at DESC, p.id DESC
         LIMIT $5"
    ))
    .bind(team_ids)
    .bind(platform)
    .bind(status)
    .bind(case_id)
    .bind(limit)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)
}

/// One proposal by id.
pub async fn get(conn: &mut PgConnection, id: Uuid) -> Result<Option<Proposal>> {
    sqlx::query_as::<_, Proposal>(select!("WHERE p.id = $1"))
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
        .map_err(db)
}

/// Decide a pending proposal; `false` when it is no longer pending (or unknown).
pub async fn decide(
    conn: &mut PgConnection,
    id: Uuid,
    status: ProposalStatus,
    decided_by: &str,
) -> Result<bool> {
    let rows = sqlx::query(
        r#"
            UPDATE "proposal"
            SET "status" = $2, "decided_by" = $3, "decided_at" = now()
            WHERE "id" = $1 AND "status" = 'pending'
        "#,
    )
    .bind(id)
    .bind(status.as_str())
    .bind(decided_by)
    .execute(&mut *conn)
    .await
    .map_err(db)?;

    Ok(rows.rows_affected() == 1)
}
