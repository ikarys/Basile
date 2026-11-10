use alert_sleuth_connectors::llm::Llm;
use alert_sleuth_server::config::Config;
use alert_sleuth_server::local_auth::{self, FAILURE_WINDOW};
use alert_sleuth_server::oidc::Oidc;
use alert_sleuth_server::tools::Registry;
use alert_sleuth_server::{AppState, app};
use std::sync::Arc;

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
    let pool = alert_sleuth_store::connect(&cfg.database_url).await?;

    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("create-admin") {
        let username = args
            .get(2)
            .ok_or_else(|| anyhow::anyhow!("usage: alert-sleuth create-admin <username>"))?;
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

    let llm = cfg
        .llm
        .clone()
        .map(|llm_config| Arc::new(Llm::new(llm_config)));

    let mcp = Arc::new(alert_sleuth_connectors::mcp::load(cfg.mcp_file.as_deref())?);

    tracing::info!(
        llm_enabled = llm.is_some(),
        mcp_servers = mcp.len(),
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

    tokio::spawn(purge_expired(state.pool.clone()));
    alert_sleuth_server::detective::worker::spawn(&state);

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

/// Every hour, delete expired sessions and login failures older than the throttle window so
/// neither table grows without bound.
async fn purge_expired(pool: alert_sleuth_store::PgPool) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(3600));
    loop {
        interval.tick().await;
        let purged = async {
            let mut conn = alert_sleuth_store::acquire(&pool).await?;
            let sessions = alert_sleuth_store::sessions::purge_expired(&mut conn).await?;
            let failures = alert_sleuth_store::local_accounts::purge_failures(
                &mut conn,
                chrono::Utc::now() - FAILURE_WINDOW,
            )
            .await?;
            Ok::<_, alert_sleuth_store::Error>((sessions, failures))
        }
        .await;
        match purged {
            Ok((sessions, failures)) => tracing::info!(sessions, failures, "expired rows purged"),
            Err(error) => tracing::warn!(%error, "purge failed"),
        }
    }
}
