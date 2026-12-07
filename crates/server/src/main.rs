use basile_connectors::llm::Llm;
use basile_server::config::Config;
use basile_server::local_auth::{self, FAILURE_WINDOW};
use basile_server::model::LlmSlot;
use basile_server::oidc::Oidc;
use basile_server::tools::Registry;
use basile_server::{AppState, app};
use std::sync::Arc;
use time::OffsetDateTime;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cfg = Config::from_env()?;
    let pool = basile_store::connect(&cfg.database_url).await?;

    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("create-admin") {
        let username = args
            .get(2)
            .ok_or_else(|| anyhow::anyhow!("usage: basile create-admin <username>"))?;
        return local_auth::create_admin(&pool, username).await;
    }

    #[cfg(feature = "dev-auth")]
    tracing::warn!("dev-auth login is enabled");

    let oidc = if let Some(oidc_cfg) = cfg.oidc.as_ref() {
        Some(Arc::new(
            Oidc::discover(oidc_cfg, format!("{}/auth/callback", cfg.public_url)).await?,
        ))
    } else {
        None
    };

    if oidc.is_none() && cfg.auth_sources.oidc {
        #[cfg(feature = "dev-auth")]
        tracing::warn!("OIDC not configured: dev-auth login only");

        #[cfg(not(feature = "dev-auth"))]
        anyhow::bail!("OIDC_ISSUER_URL is required");
    }

    let tools = Arc::new(Registry::load(cfg.tools_file.as_deref())?);

    let llm = LlmSlot::new(
        cfg.llm
            .clone()
            .map(|llm_config| Arc::new(Llm::new(llm_config))),
    );

    let mcp = Arc::new(basile_connectors::mcp::Registry::new(
        basile_connectors::mcp::load(cfg.mcp_file.as_deref())?,
    ));

    tracing::info!(
        llm_from_environment = llm.get().is_some(),
        mcp_file_servers = mcp.snapshot().len(),
        "connection configuration loaded"
    );

    let state = AppState {
        pool,
        tools,
        config: Arc::new(cfg),
        oidc,
        llm,
        mcp,
    };

    if let Some(secrets) = state.config.secrets.as_ref() {
        let converted = match basile_store::acquire(&state.pool).await {
            Ok(mut conn) => basile_store::mcp_servers::convert_legacy_keys(&mut conn, secrets)
                .await
                .map_err(anyhow::Error::from),
            Err(error) => Err(error.into()),
        };
        match converted {
            Ok(0) => {}
            Ok(converted) => tracing::info!(converted, "legacy mcp api keys converted to headers"),
            Err(error) => tracing::warn!(%error, "legacy mcp api key conversion failed"),
        }
    }

    if let Err(error) = basile_server::mcp_reload::reload(&state).await {
        tracing::warn!(%error, "mcp servers reload failed");
    }
    basile_server::mcp_reload::spawn(state.clone());

    if let Err(error) = basile_server::model::reload(&state).await {
        tracing::warn!(%error, "model reload failed");
    }
    basile_server::model::spawn(state.clone());

    tokio::spawn(schedule_discovery(state.clone()));
    tokio::spawn(purge_expired(state.clone()));
    let worker_state = state.clone();
    basile_precinct::worker::spawn(move || worker_state.precinct(), state.config.agent_workers);

    if let Some(addr) = state.config.metrics_addr.as_deref() {
        basile_server::metrics::serve(addr, state.pool.clone()).await?;
    }

    let listener = tokio::net::TcpListener::bind(&state.config.bind_addr).await?;
    tracing::info!(bind_addr = %state.config.bind_addr, "listening");

    let ctrl_c = tokio::signal::ctrl_c();
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let shutdown = async move {
        tokio::select! {
            _ = ctrl_c => {},
            _ = sigterm.recv() => {},
        }
    };

    axum::serve(
        listener,
        app(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await?;

    Ok(())
}

/// Every hour, delete expired sessions and login failures, archive closed cases that have
/// passed the retention window, then run the Superintendent reviews that are due.
async fn purge_expired(state: basile_server::AppState) {
    let pool = &state.pool;
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(3600));
    loop {
        interval.tick().await;
        log_purge(purge_rows(pool).await);
        log_archive(archive_stale(pool).await);
        log_review(basile_server::superintendent::review_casebook(pool).await);
        match basile_server::superintendent::review_platform(&state).await {
            Ok(n) if n > 0 => tracing::info!(filed = n, "superintendent setting proposals filed"),
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "superintendent platform review failed"),
        }
    }
}

/// Every ten minutes, start the scheduled discovery when it is due.
async fn schedule_discovery(state: basile_server::AppState) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(600));
    loop {
        interval.tick().await;
        match basile_server::map_api::scheduled_discovery(&state).await {
            Ok(Some(case)) => tracing::info!(%case, "scheduled discovery started"),
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, "scheduled discovery failed"),
        }
    }
}

fn log_purge(result: Result<(u64, u64), basile_store::Error>) {
    match result {
        Ok((sessions, failures)) => tracing::info!(sessions, failures, "expired rows purged"),
        Err(error) => tracing::warn!(%error, "purge failed"),
    }
}

fn log_archive(result: Result<usize, basile_store::Error>) {
    match result {
        Ok(n) if n > 0 => tracing::info!(archived = n, "closed cases archived"),
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "archive failed"),
    }
}

fn log_review(result: Result<usize, basile_store::Error>) {
    match result {
        Ok(n) if n > 0 => tracing::info!(filed = n, "superintendent proposals filed"),
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "superintendent review failed"),
    }
}

async fn purge_rows(pool: &basile_store::PgPool) -> Result<(u64, u64), basile_store::Error> {
    let mut conn = basile_store::acquire(pool).await?;
    let sessions = basile_store::sessions::purge_expired(&mut conn).await?;
    let failures = basile_store::local_accounts::purge_failures(
        &mut conn,
        OffsetDateTime::now_utc() - FAILURE_WINDOW,
    )
    .await?;
    Ok((sessions, failures))
}

/// Archive closed team cases older than `settings.archive_after_days` and record an audit
/// event for each archived case.
async fn archive_stale(pool: &basile_store::PgPool) -> Result<usize, basile_store::Error> {
    let mut conn = basile_store::acquire(pool).await?;
    let settings = basile_store::settings::load(&mut conn).await?;
    drop(conn);

    let cutoff =
        OffsetDateTime::now_utc() - time::Duration::days(i64::from(settings.archive_after_days));
    let mut tx = basile_store::begin(pool).await?;
    let archived = basile_store::cases::archive_stale(&mut tx, cutoff).await?;

    for id in &archived {
        basile_store::audit::record(
            &mut tx,
            basile_store::audit::NewAuditEvent {
                actor: "system",
                actor_name: "retention",
                action: basile_store::audit::AuditAction::CaseStatusChanged,
                target: &id.to_string(),
                outcome: basile_store::audit::Outcome::Ok,
                details: serde_json::json!({
                    "status": "archived",
                    "after_days": settings.archive_after_days
                }),
            },
        )
        .await?;
    }

    basile_store::commit(tx).await?;
    Ok(archived.len())
}
