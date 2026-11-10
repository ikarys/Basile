use chrono::Utc;
use rango::prelude::*;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::models::Job;

pub const QUEUED: &str = "queued";
pub const RUNNING: &str = "running";
pub const DONE: &str = "done";
pub const FAILED: &str = "failed";

/// Enqueue a job.
pub async fn enqueue(
    conn: &mut PgConnection,
    kind: &str,
    payload: serde_json::Value,
    created_by: &str,
) -> Result<Job> {
    let now = Utc::now();
    let row = Job {
        id: FieldUuid::from(Uuid::new_v4()),
        kind: FieldVarchar::new(kind)?,
        payload: FieldJson::from(payload),
        status: FieldVarchar::new(QUEUED)?,
        attempts: FieldInt::from(0),
        run_after: FieldDateTime::from(now),
        locked_at: None,
        locked_by: None,
        created_by: FieldText::from(created_by.to_string()),
        result: None,
        error: None,
        created_at: FieldDateTime::from(now),
        updated_at: FieldDateTime::from(now),
    };
    insert(conn, row).await
}

/// Claim the next runnable job of `kind`; the claim is a lease that `heartbeat` renews.
pub async fn claim(conn: &mut PgConnection, worker: &str, kind: &str) -> Result<Option<Job>> {
    let rows = raw::<_, Job>(
        conn,
        "UPDATE job SET status = 'running', locked_at = now(), locked_by = $1, \
         attempts = attempts + 1, updated_at = now() \
         WHERE id = (SELECT id FROM job WHERE status = 'queued' AND kind = $2 AND run_after <= now() \
         ORDER BY run_after FOR UPDATE SKIP LOCKED LIMIT 1) \
         RETURNING *",
        vec![
            SqlValue::Text(worker.to_string()),
            SqlValue::Text(kind.to_string()),
        ],
    )
    .await?;
    Ok(rows.into_iter().next())
}

/// Renew a job's lease. False when the lease was lost (requeued or taken by another worker),
/// in which case the caller must stop working on it.
pub async fn heartbeat(conn: &mut PgConnection, id: Uuid, worker: &str) -> Result<bool> {
    let changed = raw_execute(
        conn,
        "UPDATE job SET locked_at = now(), updated_at = now() \
         WHERE id = $1 AND status = 'running' AND locked_by = $2",
        vec![SqlValue::Uuid(id), SqlValue::Text(worker.to_string())],
    )
    .await?;
    Ok(changed > 0)
}

/// Mark a job complete.
pub async fn complete(conn: &mut PgConnection, id: Uuid, result: serde_json::Value) -> Result<()> {
    raw_execute(
        conn,
        "UPDATE job SET status = 'done', locked_at = NULL, locked_by = NULL, \
         result = $1, updated_at = now() WHERE id = $2",
        vec![SqlValue::Json(result), SqlValue::Uuid(id)],
    )
    .await?;
    Ok(())
}

/// Mark a job failed or retryable.
pub async fn fail(
    conn: &mut PgConnection,
    id: Uuid,
    error: &str,
    retry_in: Option<chrono::Duration>,
) -> Result<()> {
    match retry_in {
        Some(delay) => {
            raw_execute(
                conn,
                "UPDATE job SET status = 'queued', run_after = $1, locked_at = NULL, \
                 locked_by = NULL, error = $2, updated_at = now() WHERE id = $3",
                vec![
                    SqlValue::DateTime(Utc::now() + delay),
                    SqlValue::Text(error.to_string()),
                    SqlValue::Uuid(id),
                ],
            )
            .await?;
        }
        None => {
            raw_execute(
                conn,
                "UPDATE job SET status = 'failed', locked_at = NULL, locked_by = NULL, \
                 error = $1, updated_at = now() WHERE id = $2",
                vec![SqlValue::Text(error.to_string()), SqlValue::Uuid(id)],
            )
            .await?;
        }
    }
    Ok(())
}

/// Requeue stale running jobs.
pub async fn requeue_stale(conn: &mut PgConnection, older_than: chrono::Duration) -> Result<u64> {
    let cutoff = Utc::now() - older_than;
    raw_execute(
        conn,
        "UPDATE job SET status = 'queued', locked_at = NULL, locked_by = NULL, \
         updated_at = now() WHERE status = 'running' AND locked_at < $1",
        vec![SqlValue::DateTime(cutoff)],
    )
    .await
}

/// Get a job by id.
pub async fn get(conn: &mut PgConnection, id: Uuid) -> Result<Option<Job>> {
    rango::get::<_, Job>(conn, &SqlValue::Uuid(id)).await
}
