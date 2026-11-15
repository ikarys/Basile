//! Prometheus metrics, served on their own address so the public ingress never exposes them.
//!
//! Labels stay low-cardinality and carry no user data: a route template, never a raw path,
//! a case id or a user name.

use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{MatchedPath, Request};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::get;
use metrics_exporter_prometheus::{Matcher, PrometheusBuilder, PrometheusHandle};

const BUCKETS: &[f64] = &[
    0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 600.0,
];
const UPKEEP_EVERY: Duration = Duration::from_secs(15);

/// A recorder with the duration buckets set, not yet installed.
fn recorder() -> metrics_exporter_prometheus::PrometheusRecorder {
    PrometheusBuilder::new()
        .set_buckets_for_metric(Matcher::Suffix("_seconds".to_string()), BUCKETS)
        .expect("BUCKETS is not empty")
        .build_recorder()
}

/// Install the global recorder and serve `/metrics` on `addr`. Every 15 s the exporter's
/// upkeep runs and the job queue gauges are refreshed.
pub async fn serve(addr: &str, pool: basile_store::PgPool) -> anyhow::Result<()> {
    let recorder = recorder();
    let handle = recorder.handle();
    metrics::set_global_recorder(recorder)?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(metrics_addr = %addr, "metrics listening");

    tokio::spawn(upkeep(handle.clone(), pool));
    let router = Router::new().route("/metrics", get(move || async move { handle.render() }));
    tokio::spawn(async move {
        if let Err(error) = axum::serve(listener, router).await {
            tracing::warn!(%error, "metrics listener stopped");
        }
    });
    Ok(())
}

async fn upkeep(handle: PrometheusHandle, pool: basile_store::PgPool) {
    let mut tick = tokio::time::interval(UPKEEP_EVERY);
    loop {
        tick.tick().await;
        handle.run_upkeep();
        match queue_depth(&pool).await {
            Ok((queued, oldest)) => {
                metrics::gauge!("basile_jobs_queued").set(queued as f64);
                metrics::gauge!("basile_jobs_oldest_queued_seconds").set(oldest);
            }
            Err(error) => tracing::warn!(%error, "job queue depth read failed"),
        }
    }
}

async fn queue_depth(pool: &basile_store::PgPool) -> anyhow::Result<(i64, f64)> {
    let mut conn = basile_store::acquire(pool).await?;
    Ok(basile_store::jobs::queue_depth(&mut conn).await?)
}

/// Count and time every request by its route template; requests no route matched share one label.
pub async fn track(request: Request, next: Next) -> Response {
    let method = request.method().to_string();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or_else(|| "unmatched".to_string(), |path| path.as_str().to_string());
    let started = Instant::now();
    let response = next.run(request).await;
    let status = response.status().as_u16().to_string();
    metrics::counter!(
        "basile_http_requests_total",
        "method" => method.clone(),
        "route" => route.clone(),
        "status" => status
    )
    .increment(1);
    metrics::histogram!(
        "basile_http_request_duration_seconds",
        "method" => method,
        "route" => route
    )
    .record(started.elapsed().as_secs_f64());
    response
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    use super::*;

    #[tokio::test]
    async fn requests_are_labelled_by_route_template_not_raw_path() {
        let recorder = recorder();
        let handle = recorder.handle();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let app = Router::new()
            .route("/api/cases/{id}", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn(track));

        for uri in ["/api/cases/7f1c", "/elsewhere"] {
            let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
            app.clone().oneshot(request).await.unwrap();
        }

        let rendered = handle.render();
        assert!(rendered.contains(
            r#"basile_http_requests_total{method="GET",route="/api/cases/{id}",status="200"} 1"#
        ));
        assert!(rendered.contains(r#"route="unmatched",status="404"} 1"#));
        assert!(!rendered.contains("7f1c"));
        assert!(rendered.contains("basile_http_request_duration_seconds_bucket"));
    }
}
