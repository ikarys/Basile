//! The audit log listing endpoint.

use axum::extract::{Query, State};
use axum::response::Json;
use basile_domain::policy::{Action, Scope};
use basile_store::audit;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::AppState;
use crate::auth::CurrentUser;
use crate::error::ApiResult;

#[derive(Deserialize)]
pub(crate) struct AuditQuery {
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
    #[serde(with = "time::serde::rfc3339")]
    at: OffsetDateTime,
    actor: String,
    actor_name: String,
    action: String,
    target: String,
    outcome: String,
    details: serde_json::Value,
}

#[derive(Serialize)]
pub(crate) struct AuditListResponse {
    events: Vec<AuditEventResponse>,
    next_before_id: Option<i64>,
}

pub(crate) async fn audit_handler(
    State(state): State<AppState>,
    user: CurrentUser,
    Query(query): Query<AuditQuery>,
) -> ApiResult<Json<AuditListResponse>> {
    user.require(&state, Action::ViewAudit, Scope::Platform)
        .await?;

    let actor = query.actor.filter(|value| !value.is_empty());
    let action = query.action.filter(|value| !value.is_empty());
    let limit = audit::effective_limit(query.limit);

    let filter = audit::AuditFilter {
        actor: actor.as_deref(),
        action: action.as_deref(),
        before_id: query.before_id,
        limit,
    };

    let mut conn = basile_store::acquire(&state.pool).await?;

    let events = audit::list(&mut conn, &filter).await?;

    let events: Vec<AuditEventResponse> = events
        .iter()
        .map(|event| AuditEventResponse {
            id: event.id.0.unwrap_or_default(),
            at: event.at.0,
            actor: event.actor.0.clone(),
            actor_name: event.actor_name.0.clone(),
            action: event.action.to_string(),
            target: event.target.0.clone(),
            outcome: event.outcome.to_string(),
            details: event.details.0.clone(),
        })
        .collect();

    let next_before_id = if usize::try_from(limit).is_ok_and(|limit| events.len() == limit) {
        events.last().map(|event| event.id)
    } else {
        None
    };

    Ok(Json(AuditListResponse {
        events,
        next_before_id,
    }))
}
