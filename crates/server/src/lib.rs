//! basile HTTP server: auth, API and portal.

mod admin;
pub mod ai;
mod alerts_api;
mod audit_api;
pub mod auth;
pub mod config;
mod connections;
pub mod detective;
pub mod error;
pub mod local_auth;
pub mod map_api;
pub mod mcp_oauth;
pub mod mcp_reload;
mod mcp_servers_api;
pub mod metrics;
pub mod model;
pub mod oidc;
mod proposals_api;
mod recipes_api;
mod settings_api;
pub mod superintendent;
pub mod tool_toggles;
pub mod tools;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::http::header::{HeaderName, HeaderValue};
use axum::response::Json;
use axum::routing::{any, get, post, put};
use basile_domain::policy::{Action, Scope};
use basile_precinct::Declaration;
use basile_store::{PgPool, users};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::TraceLayer;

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
    pub llm: model::LlmSlot,
    pub mcp: Arc<basile_connectors::mcp::Registry>,
}

/// The components this server runs; each case kind needs exactly one.
pub const COMPONENTS: &[Declaration] = &[
    basile_investigator::DECLARATION,
    basile_discovery::DECLARATION,
    basile_analyst::DECLARATION,
];

impl AppState {
    /// The engine's view of this state, with the model client current at the time of the call.
    pub fn precinct(&self) -> basile_precinct::Precinct {
        basile_precinct::Precinct {
            pool: self.pool.clone(),
            llm: self.llm.get(),
            mcp: self.mcp.clone(),
            read_only_mode: self.config.read_only_mode,
            components: COMPONENTS,
        }
    }
}

/// Build the HTTP application.
pub fn app(state: AppState) -> Router {
    let web_dir = state.config.web_dir.clone();

    let mut router = Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .merge(auth::routes())
        .merge(local_auth::routes())
        .route("/api/me", get(me))
        .route("/api/me/locale", put(set_locale))
        .route("/api/tools", get(tools_handler))
        .route("/api/audit", get(audit_api::audit_handler))
        .route("/api/connections", get(connections::status))
        .route("/api/connections/llm-test", post(connections::llm_test))
        .route("/api/usage", get(connections::usage))
        .merge(admin::routes())
        .merge(tool_toggles::routes())
        .merge(map_api::routes())
        .merge(settings_api::routes())
        .merge(mcp_servers_api::routes())
        .merge(mcp_oauth::routes())
        .merge(model::routes())
        .merge(recipes_api::routes())
        .merge(proposals_api::routes())
        .merge(alerts_api::routes())
        .merge(detective::api::routes());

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
        .layer(axum::middleware::from_fn(metrics::track))
        .layer(TraceLayer::new_for_http().make_span_with(request_span))
        .with_state(state)
}

/// The span of one request. The query string is left out: it carries OIDC codes and state.
fn request_span(request: &axum::http::Request<axum::body::Body>) -> tracing::Span {
    tracing::info_span!("http", method = %request.method(), path = request.uri().path())
}

async fn healthz() -> &'static str {
    "ok"
}

async fn readyz(State(state): State<AppState>) -> Result<&'static str, (StatusCode, &'static str)> {
    match basile_store::ping(&state.pool).await {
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
struct MembershipView {
    team_id: uuid::Uuid,
    team_name: String,
    role: basile_domain::TeamRole,
}

#[derive(Serialize)]
struct MeResponse {
    subject: String,
    name: String,
    email: Option<String>,
    platform_admin: bool,
    memberships: Vec<MembershipView>,
    csrf_token: String,
    locale: Option<String>,
    version: &'static str,
}

async fn me(State(state): State<AppState>, user: CurrentUser) -> ApiResult<Json<MeResponse>> {
    user.require(&state, Action::ViewPortal, Scope::Platform)
        .await?;

    let mut conn = basile_store::acquire(&state.pool).await?;
    let names: std::collections::HashMap<uuid::Uuid, String> = basile_store::teams::list(&mut conn)
        .await?
        .into_iter()
        .map(|team| (team.id.0, team.name.to_string()))
        .collect();
    // A membership whose team was deleted after login is dropped from the view only; the policy still sees the snapshot.
    let memberships = user
        .principal
        .access
        .memberships
        .iter()
        .filter_map(|m| {
            Some(MembershipView {
                team_id: m.team_id,
                team_name: names.get(&m.team_id)?.clone(),
                role: m.role,
            })
        })
        .collect();

    Ok(Json(MeResponse {
        subject: user.principal.subject,
        name: user.principal.name,
        email: user.principal.email,
        platform_admin: user.principal.access.platform_admin,
        memberships,
        csrf_token: user.csrf_token,
        locale: user.locale,
        version: env!("CARGO_PKG_VERSION"),
    }))
}

/// Locales the web client ships translations for.
pub const SUPPORTED_LOCALES: &[&str] = &["en", "fr"];

#[derive(Deserialize)]
struct LocaleRequest {
    locale: Option<String>,
}

async fn set_locale(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(body): Json<LocaleRequest>,
) -> ApiResult<StatusCode> {
    user.require(&state, Action::ViewPortal, Scope::Platform)
        .await?;
    let locale = body.locale.as_deref();
    if locale.is_some_and(|tag| !SUPPORTED_LOCALES.contains(&tag)) {
        return Err(ApiError::BadRequest("invalid_locale"));
    }
    let mut conn = basile_store::acquire(&state.pool).await?;
    users::set_locale(&mut conn, user.user_id, locale).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct ToolsResponse {
    tools: Vec<ToolStatus>,
}

async fn tools_handler(
    State(state): State<AppState>,
    user: CurrentUser,
) -> ApiResult<Json<ToolsResponse>> {
    user.require(&state, Action::ViewPortal, Scope::Platform)
        .await?;

    let tools = state.tools.statuses(&user.principal).await;

    Ok(Json(ToolsResponse { tools }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::Mutex;

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("buffer lock").extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn every_case_kind_has_a_component() {
        for kind in ["ask", "discovery"] {
            assert_eq!(COMPONENTS.iter().filter(|d| d.kind == kind).count(), 1);
        }
    }

    #[test]
    fn system_prompts_mention_evidence_search() {
        for declaration in COMPONENTS {
            let prompt = declaration.system_prompt;
            assert!(prompt.contains("evidence_search"));
            // `basile_agent` shows raw results, never a digest.
            assert_ne!(prompt.contains("[digest]"), declaration.agent);
        }
    }

    #[test]
    fn trace_span_omits_query() {
        let buffer = Buffer::default();
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();

        let request = axum::http::Request::builder()
            .uri("/auth/callback?code=SECRET&state=S2")
            .body(axum::body::Body::empty())
            .expect("build request");

        tracing::subscriber::with_default(subscriber, || {
            let span = request_span(&request);
            let _entered = span.enter();
            tracing::info!("request seen");
        });

        let output = String::from_utf8(buffer.0.lock().expect("buffer lock").clone())
            .expect("log output is utf8");
        assert!(output.contains("/auth/callback"), "{output}");
        assert!(!output.contains("SECRET"), "{output}");
    }
}
