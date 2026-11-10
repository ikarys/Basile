//! Environment-map routes: discovery runs.
//!
//! A discovery case belongs to no team, so every route here is `ManagePlatform` on the
//! platform scope (broken access control; cross-team exposure is closed because a discovery
//! case is never listed or readable through a team).

use alert_sleuth_domain::policy::{Action, Scope};
use alert_sleuth_domain::run::Budget;
use alert_sleuth_store::audit::{self, AuditAction, NewAuditEvent, Outcome};
use alert_sleuth_store::cases::{self, CaseSummary};
use alert_sleuth_store::jobs;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::get;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::AppState;
use crate::auth::CurrentUser;
use crate::detective::{discovery_toolset, worker};
use crate::error::{ApiError, ApiResult};

/// Discovery routes.
pub fn routes() -> Router<AppState> {
    Router::new().route("/api/map/discoveries", get(list).post(start))
}

#[derive(Deserialize)]
struct StartBody {
    connectors: Vec<String>,
}

/// Tool calls a discovery run may make: it walks several sources, so more than a question.
const DISCOVERY_TOOL_CALLS: u32 = 60;

/// Start a discovery run over the chosen sources. The question text is fixed and holds only
/// source ids, so it is safe to audit by id and to show.
async fn start(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(body): Json<StartBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    let mut connectors = body.connectors;
    connectors.sort();
    connectors.dedup();
    if connectors.is_empty()
        || !connectors
            .iter()
            .all(|id| state.mcp.iter().any(|server| &server.id == id))
    {
        return Err(ApiError::BadRequest("invalid_input"));
    }
    if state.llm.is_none() {
        return Err(ApiError::BadRequest("llm_not_configured"));
    }
    let (toolset, unreachable) = discovery_toolset(&state, &connectors)
        .await
        .map_err(ApiError::Internal)?;
    let mut question = format!(
        "Build the environment map for these sources: {}.",
        connectors.join(", ")
    );
    if !unreachable.is_empty() {
        question.push_str(&format!(
            "\nUnreachable when the run started: {}.",
            unreachable.join(", ")
        ));
    }
    let budget = Budget {
        max_tool_calls: DISCOVERY_TOOL_CALLS,
        ..Budget::DEFAULT
    };
    let mut tx = alert_sleuth_store::begin(&state.pool).await?;
    let (case, run) = cases::create_discovery(
        &mut tx,
        &question,
        &connectors,
        user.user_id,
        serde_json::to_value(&toolset).map_err(|e| ApiError::Internal(e.into()))?,
        serde_json::to_value(budget).map_err(|e| ApiError::Internal(e.into()))?,
    )
    .await?;
    jobs::enqueue(
        &mut tx,
        worker::KIND,
        json!({ "run_id": run.id.0 }),
        &user.principal.subject,
    )
    .await?;
    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action: AuditAction::DiscoveryStarted,
            target: &case.id.0.to_string(),
            outcome: Outcome::Ok,
            details: json!({ "connectors": connectors }),
        },
    )
    .await?;
    alert_sleuth_store::commit(tx).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "case_id": case.id.0, "run_id": run.id.0 })),
    ))
}

/// Discovery cases, newest first.
async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
) -> ApiResult<Json<Vec<CaseSummary>>> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    let mut conn = alert_sleuth_store::acquire(&state.pool).await?;
    Ok(Json(cases::list_discoveries(&mut conn).await?))
}
