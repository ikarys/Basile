//! alert-sleuth HTTP server: auth, API and portal.

pub mod ai;
pub mod auth;
pub mod config;
mod connections;
pub mod error;
pub mod oidc;
pub mod tools;

use alert_sleuth_domain::policy::Action;
use alert_sleuth_store::PgPool;
use alert_sleuth_store::audit;
use axum::Router;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::http::header::{HeaderName, HeaderValue};
use axum::response::Json;
use axum::routing::{any, get, post};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::set_header::SetResponseHeaderLayer;

use crate::auth::CurrentUser;
use crate::config::Config;
use crate::error::{ApiError, ApiResult};
use crate::oidc::Oidc;
use crate::tools::ToolStatus;

#[cfg(all(feature = "dev-auth", not(debug_assertions)))]
compile_error!("dev-auth must never be enabled in release builds");

/// Shared application state.
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<Config>,
    pub oidc: Option<Arc<Oidc>>,
    pub tools: Arc<tools::Registry>,
    pub llm: Option<Arc<alert_sleuth_connectors::llm::Llm>>,
    pub mcp: Arc<Vec<alert_sleuth_connectors::mcp::McpServer>>,
}

/// Build the HTTP application.
pub fn app(state: AppState) -> Router {
    let web_dir = state.config.web_dir.clone();

    let mut router = Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .merge(auth::routes())
        .route("/api/me", get(me))
        .route("/api/tools", get(tools_handler))
        .route("/api/audit", get(audit_handler))
        .route("/api/connections", get(connections::status))
        .route("/api/connections/llm-test", post(connections::llm_test))
        .route("/api/usage", get(connections::usage));

    if let Some(dir) = web_dir {
        let dir = std::path::PathBuf::from(dir);

        router = router
            .route("/api/{*rest}", any(not_found))
            .route("/auth/{*rest}", any(not_found))
            .fallback_service(
                ServeDir::new(dir.clone()).fallback(ServeFile::new(dir.join("index.html"))),
            );
    }

    router
        .layer(SetResponseHeaderLayer::if_not_present(
            HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            HeaderName::from_static("referrer-policy"),
            HeaderValue::from_static("same-origin"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            HeaderName::from_static("x-frame-options"),
            HeaderValue::from_static("DENY"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            HeaderName::from_static("content-security-policy"),
            HeaderValue::from_static(
                "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
            ),
        ))
        .with_state(state)
}

async fn healthz() -> &'static str {
    "ok"
}

async fn readyz(State(state): State<AppState>) -> Result<&'static str, (StatusCode, &'static str)> {
    match sqlx::query("SELECT 1").execute(&state.pool).await {
        Ok(_) => Ok("ok"),
        Err(_) => Err((StatusCode::SERVICE_UNAVAILABLE, "db unavailable")),
    }
}

async fn not_found() -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "error": "not found" })),
    )
}

#[derive(Serialize)]
struct MeResponse {
    subject: String,
    name: String,
    email: Option<String>,
    roles: Vec<String>,
    csrf_token: String,
}

async fn me(user: CurrentUser) -> ApiResult<Json<MeResponse>> {
    user.require(Action::ViewPortal)?;

    Ok(Json(MeResponse {
        subject: user.principal.subject,
        name: user.principal.name,
        email: user.principal.email,
        roles: user
            .principal
            .roles
            .iter()
            .map(|role| role.as_str().to_string())
            .collect(),
        csrf_token: user.csrf_token,
    }))
}

#[derive(Serialize)]
struct ToolsResponse {
    tools: Vec<ToolStatus>,
}

async fn tools_handler(
    State(state): State<AppState>,
    user: CurrentUser,
) -> ApiResult<Json<ToolsResponse>> {
    user.require(Action::ViewPortal)?;

    let tools = state.tools.statuses(&user.principal).await;

    Ok(Json(ToolsResponse { tools }))
}

#[derive(Deserialize)]
struct AuditQuery {
    #[serde(default)]
    actor: Option<String>,
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    before_id: Option<i64>,
    #[serde(default = "default_audit_limit")]
    limit: i64,
}

fn default_audit_limit() -> i64 {
    50
}

#[derive(Serialize)]
struct AuditEventResponse {
    id: i64,
    at: String,
    actor: String,
    actor_name: String,
    action: String,
    target: String,
    outcome: String,
    details: serde_json::Value,
}

#[derive(Serialize)]
struct AuditListResponse {
    events: Vec<AuditEventResponse>,
    next_before_id: Option<i64>,
}

async fn audit_handler(
    State(state): State<AppState>,
    user: CurrentUser,
    Query(query): Query<AuditQuery>,
) -> ApiResult<Json<AuditListResponse>> {
    user.require(Action::ViewAudit)?;

    let actor = query.actor.filter(|value| !value.is_empty());
    let action = query.action.filter(|value| !value.is_empty());
    let limit = query.limit.clamp(1, 500);

    let filter = audit::AuditFilter {
        actor: actor.as_deref(),
        action: action.as_deref(),
        before_id: query.before_id,
        limit,
    };

    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;

    let events = audit::list(&mut conn, &filter).await?;

    let events: Vec<AuditEventResponse> = events
        .iter()
        .map(|event| AuditEventResponse {
            id: event.id.0.unwrap_or_default(),
            at: event.at.0.to_rfc3339(),
            actor: event.actor.0.clone(),
            actor_name: event.actor_name.0.clone(),
            action: event.action.to_string(),
            target: event.target.0.clone(),
            outcome: event.outcome.to_string(),
            details: event.details.0.clone(),
        })
        .collect();

    let next_before_id = if events.len() == limit as usize {
        events.last().map(|event| event.id)
    } else {
        None
    };

    Ok(Json(AuditListResponse {
        events,
        next_before_id,
    }))
}
