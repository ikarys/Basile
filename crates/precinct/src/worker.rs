//! Workers that claim `detective.run` jobs and execute them under a heartbeat lease.
//!
//! A worker that dies stops heartbeating; after the lease any worker requeues the job and the
//! run resumes from its step log.

use std::time::Duration;
use tracing::Instrument;

use basile_domain::run::RunStatus;
use basile_store::{cases, jobs, source_cache};
use serde_json::json;
use uuid::Uuid;

use crate::Precinct;
use crate::run;

/// Job kind of an agent run; the payload is `{"run_id": <uuid>}`.
pub const KIND: &str = "detective.run";
/// A running job whose heartbeat is older than this is taken over.
const LEASE: Duration = Duration::from_secs(60);
const HEARTBEAT: Duration = Duration::from_secs(20);
const TICK: Duration = Duration::from_secs(2);
const RETRY_DELAY: Duration = Duration::from_secs(5);
/// Claims allowed per job; the next one marks the run failed instead of running it again.
const MAX_ATTEMPTS: i32 = 3;

/// How often expired source-cache entries are deleted.
const PURGE_EVERY: Duration = Duration::from_secs(600);

/// Start `agent_workers` background workers (none when it is 0, for an HTTP-only process),
/// plus one task that purges the source cache. `precinct` is called whenever a worker needs the
/// engine's view, so a model client replaced at runtime reaches the runs started after the change.
pub fn spawn(precinct: impl Fn() -> Precinct + Clone + Send + 'static, workers: usize) {
    if workers > 0 {
        let precinct = precinct.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(PURGE_EVERY);
            loop {
                tick.tick().await;
                if let Err(error) = purge_cache(&precinct()).await {
                    tracing::warn!(%error, "source cache purge failed");
                }
            }
        });
    }
    for _ in 0..workers {
        let precinct = precinct.clone();
        let worker_id = format!("worker-{}", Uuid::new_v4());
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(TICK);
            loop {
                tick.tick().await;
                let p = precinct();
                if let Err(error) = requeue(&p).await {
                    tracing::warn!(%error, "requeue of stale jobs failed");
                }
                loop {
                    match run_one(&p, &worker_id).await {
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

async fn purge_cache(p: &Precinct) -> anyhow::Result<()> {
    let mut conn = basile_store::acquire(&p.pool).await?;
    source_cache::purge(&mut conn).await?;
    Ok(())
}

async fn requeue(p: &Precinct) -> anyhow::Result<()> {
    let mut conn = basile_store::acquire(&p.pool).await?;
    jobs::requeue_stale(&mut conn, time::Duration::try_from(LEASE)?).await?;
    Ok(())
}

/// Claim and process one queued job; false when there was none.
pub async fn run_one(p: &Precinct, worker_id: &str) -> anyhow::Result<bool> {
    let mut conn = basile_store::acquire(&p.pool).await?;
    let Some(job) = jobs::claim(&mut conn, worker_id, KIND).await? else {
        return Ok(false);
    };
    drop(conn);
    let job_id = job.id.0;

    let Some(run_id) = job.payload.0["run_id"]
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok())
    else {
        let mut conn = basile_store::acquire(&p.pool).await?;
        jobs::fail(&mut conn, job_id, worker_id, "invalid payload", None).await?;
        return Ok(true);
    };

    if job.attempts.0 > MAX_ATTEMPTS {
        give_up(p, worker_id, job_id, run_id).await?;
        return Ok(true);
    }

    supervise(p, worker_id, job_id, run_id).await?;
    Ok(true)
}

/// Fail the run and its job for good: a run that keeps killing its workers must not loop.
async fn give_up(p: &Precinct, worker_id: &str, job_id: Uuid, run_id: Uuid) -> anyhow::Result<()> {
    let mut conn = basile_store::acquire(&p.pool).await?;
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
    p: &Precinct,
    worker_id: &str,
    job_id: Uuid,
    run_id: Uuid,
) -> anyhow::Result<()> {
    let outcome = run_with_lease(p, worker_id, job_id, run_id).await;
    let mut conn = basile_store::acquire(&p.pool).await?;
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
    p: &Precinct,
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
            let renewed = match basile_store::acquire(&p.pool).await {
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
        let p = p.clone();
        // The span puts the run id on every line the run logs, the model calls included.
        async move { run::execute(&p, run_id).await }
            .instrument(tracing::info_span!("run", run = %run_id))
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
    conn: &mut basile_store::PgConnection,
    job_id: Uuid,
    worker_id: &str,
) -> anyhow::Result<()> {
    jobs::fail(
        conn,
        job_id,
        worker_id,
        "run error",
        Some(time::Duration::try_from(RETRY_DELAY)?),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_are_stable() {
        assert_eq!(KIND, "detective.run");
    }
}
