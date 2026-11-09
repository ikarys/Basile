//! alert-sleuth HTTP server: auth, API and portal.

pub mod auth;
pub mod config;
pub mod error;
pub mod oidc;

use alert_sleuth_domain::policy::Action;
use alert_sleuth_store::PgPool;
use axum::Router;
use axum::extract::State;
use axum::response::Json;
use axum::routing::get;
use serde::Serialize;
use std::sync::Arc;

use crate::auth::CurrentUser;
use crate::config::Config;
use crate::error::ApiResult;
use crate::oidc::Oidc;

#[cfg(all(feature = "dev-auth", not(debug_assertions)))]
compile_error!("dev-auth must never be enabled in release builds");

/// Shared application state.
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<Config>,
    pub oidc: Option<Arc<Oidc>>,
}

/// Build the HTTP application.
pub fn app(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .merge(auth::routes())
        .route("/api/me", get(me))
        .with_state(state)
}

async fn healthz() -> &'static str {
    "ok"
}

async fn readyz(
    State(state): State<AppState>,
) -> Result<&'static str, (axum::http::StatusCode, &'static str)> {
    match sqlx::query("SELECT 1").execute(&state.pool).await {
        Ok(_) => Ok("ok"),
        Err(_) => Err((
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "db unavailable",
        )),
    }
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
