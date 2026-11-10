//! Workers that claim `detective.run` jobs and execute them under a heartbeat lease.
//!
//! A worker that dies stops heartbeating; after the lease any worker requeues the job and the
//! run resumes from its step log.

use std::time::Duration;

use alert_sleuth_domain::run::RunStatus;
use alert_sleuth_store::{cases, jobs};
use serde_json::json;
use uuid::Uuid;

use super::run;
use crate::AppState;

/// Job kind of an agent run; the payload is `{"run_id": <uuid>}`.
pub const KIND: &str = "detective.run";
/// A running job whose heartbeat is older than this is taken over.
const LEASE: Duration = Duration::from_secs(60);
const HEARTBEAT: Duration = Duration::from_secs(20);
const TICK: Duration = Duration::from_secs(2);
const RETRY_DELAY: Duration = Duration::from_secs(5);
/// Claims allowed per job; the next one marks the run failed instead of running it again.
const MAX_ATTEMPTS: i32 = 3;

/// Start `agent_workers` background workers (none when it is 0, for an HTTP-only process).
pub fn spawn(state: &AppState) {
    for _ in 0..state.config.agent_workers {
        let state = state.clone();
        let worker_id = format!("worker-{}", Uuid::new_v4());
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(TICK);
            loop {
                tick.tick().await;
                if let Err(error) = requeue(&state).await {
                    tracing::warn!(%error, "requeue of stale jobs failed");
                }
                loop {
                    match run_one(&state, &worker_id).await {
                        Ok(true) => {}
                        Ok(false) => break,
                        Err(error) => {
                            tracing::warn!(%error, "worker iteration failed");
                            break;
                        }
                    }
                }
            }
        });
    }
}

async fn requeue(state: &AppState) -> anyhow::Result<()> {
    let mut conn = alert_sleuth_store::acquire(&state.pool).await?;
    jobs::requeue_stale(&mut conn, chrono::Duration::from_std(LEASE)?).await?;
    Ok(())
}

/// Claim and process one queued job; false when there was none.
pub async fn run_one(state: &AppState, worker_id: &str) -> anyhow::Result<bool> {
    let mut conn = alert_sleuth_store::acquire(&state.pool).await?;
    let Some(job) = jobs::claim(&mut conn, worker_id, KIND).await? else {
        return Ok(false);
    };
    drop(conn);
    let job_id = job.id.0;

    let Some(run_id) = job.payload.0["run_id"]
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok())
    else {
        let mut conn = alert_sleuth_store::acquire(&state.pool).await?;
        jobs::fail(&mut conn, job_id, worker_id, "invalid payload", None).await?;
        return Ok(true);
    };

    if job.attempts.0 > MAX_ATTEMPTS {
        give_up(state, worker_id, job_id, run_id).await?;
        return Ok(true);
    }

    supervise(state, worker_id, job_id, run_id).await?;
    Ok(true)
}

/// Fail the run and its job for good: a run that keeps killing its workers must not loop.
async fn give_up(
    state: &AppState,
    worker_id: &str,
    job_id: Uuid,
    run_id: Uuid,
) -> anyhow::Result<()> {
    let mut conn = alert_sleuth_store::acquire(&state.pool).await?;
    if let Some(run) = cases::get_run(&mut conn, run_id).await? {
        cases::set_run_state(
            &mut conn,
            run_id,
            RunStatus::Failed,
            run.used.0,
            None,
            None,
            Some("too_many_attempts"),
        )
        .await?;
    }
    jobs::fail(&mut conn, job_id, worker_id, "too many attempts", None).await?;
    Ok(())
}

/// Run the job while heartbeating its lease, then record the outcome.
async fn supervise(
    state: &AppState,
    worker_id: &str,
    job_id: Uuid,
    run_id: Uuid,
) -> anyhow::Result<()> {
    let outcome = run_with_lease(state, worker_id, job_id, run_id).await;
    let mut conn = alert_sleuth_store::acquire(&state.pool).await?;
    match outcome {
        // The lease is gone: another worker owns the job, so leave it alone.
        None => tracing::warn!(run = %run_id, "lease lost, run abandoned"),
        Some(Ok(())) => jobs::complete(&mut conn, job_id, worker_id, json!({})).await?,
        Some(Err(error)) => {
            tracing::warn!(run = %run_id, %error, "run failed, job will retry");
            retry_later(&mut conn, job_id, worker_id).await?;
        }
    }
    Ok(())
}

/// The run's result, or `None` when the lease was lost first. The run is a separate task so a
/// panic in it costs one attempt, not the worker.
async fn run_with_lease(
    state: &AppState,
    worker_id: &str,
    job_id: Uuid,
    run_id: Uuid,
) -> Option<anyhow::Result<()>> {
    let heartbeat = async {
        let mut tick = tokio::time::interval(HEARTBEAT);
        tick.tick().await;
        let mut last_ok = tokio::time::Instant::now();
        loop {
            tick.tick().await;
            // A transient DB error is retried on the next tick; only a lost lease or a whole
            // lease without a renewal (another worker may have requeued the job) stops the run.
            let renewed = match alert_sleuth_store::acquire(&state.pool).await {
                Ok(mut conn) => jobs::heartbeat(&mut conn, job_id, worker_id).await,
                Err(error) => Err(error),
            };
            match renewed {
                Ok(true) => last_ok = tokio::time::Instant::now(),
                Ok(false) => return,
                Err(_) => {
                    tracing::warn!(run = %run_id, class = "db", "heartbeat failed, retrying");
                    if last_ok.elapsed() >= LEASE {
                        return;
                    }
                }
            }
        }
    };
    let mut task = tokio::spawn({
        let state = state.clone();
        async move { run::execute(&state, run_id).await }
    });
    tokio::select! {
        // The panic payload is dropped: it may hold tool output.
        joined = &mut task => Some(joined.unwrap_or_else(|_| Err(anyhow::anyhow!("run task panicked")))),
        _ = heartbeat => {
            task.abort();
            None
        }
    }
}

async fn retry_later(
    conn: &mut alert_sleuth_store::PgConnection,
    job_id: Uuid,
    worker_id: &str,
) -> anyhow::Result<()> {
    jobs::fail(
        conn,
        job_id,
        worker_id,
        "run error",
        Some(chrono::Duration::from_std(RETRY_DELAY)?),
    )
    .await?;
    Ok(())
}
