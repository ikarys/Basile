//! Alert ingest and webhook management.
//!
//! Guards broken authentication, broken access control, and resource exhaustion.

use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode, header::AUTHORIZATION};
use axum::routing::{get, post};
use axum::{Json, Router};
use basile_domain::alert::{Notification, question};
use basile_domain::policy::{Action, Scope};
use basile_forensics::redact;
use basile_precinct::toolset::{
    available_connectors, map_for, snapshot_toolset, with_memory_tools,
};
use basile_precinct::worker::KIND;
use basile_store::alerts;
use basile_store::audit::{self, AuditAction, NewAuditEvent, Outcome};
use basile_store::cases;
use basile_store::jobs;
use basile_store::settings;
use basile_store::teams;
use basile_store::{acquire, begin, commit};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult};

const QUESTION_MAX_CHARS: usize = 4_000;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/alerts",
            post(ingest).layer(DefaultBodyLimit::max(1 << 20)),
        )
        .route(
            "/api/teams/{id}/alert-webhook",
            get(show).post(rotate).delete(remove),
        )
}

/// Team admins can read webhook status; the bearer token itself is not returned.
async fn show(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(team_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    user.require(&state, Action::ManageTeamTools, Scope::Team(team_id))
        .await?;

    let mut conn = acquire(&state.pool).await?;
    if !teams::exists(&mut conn, team_id).await? {
        return Err(ApiError::NotFound);
    }

    let info = alerts::webhook_info(&mut conn, team_id).await?;
    Ok(Json(json!({ "webhook": info })))
}

/// Creates or rotates the team webhook; the bearer token appears only in this response.
async fn rotate(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(team_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    user.require(&state, Action::ManageTeamTools, Scope::Team(team_id))
        .await?;

    let mut conn = acquire(&state.pool).await?;
    if !teams::exists(&mut conn, team_id).await? {
        return Err(ApiError::NotFound);
    }

    let mut tx = begin(&state.pool).await?;
    let token = alerts::rotate_webhook(&mut tx, team_id, user.user_id).await?;
    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action: AuditAction::AlertWebhookRotated,
            target: &team_id.to_string(),
            outcome: Outcome::Ok,
            details: json!({}),
        },
    )
    .await?;
    commit(tx).await?;

    Ok(Json(json!({ "token": token })))
}

/// Deletes the team webhook; a missing webhook or team is a 404.
async fn remove(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(team_id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    user.require(&state, Action::ManageTeamTools, Scope::Team(team_id))
        .await?;

    let mut conn = acquire(&state.pool).await?;
    if !teams::exists(&mut conn, team_id).await? {
        return Err(ApiError::NotFound);
    }

    let mut tx = begin(&state.pool).await?;
    let deleted = alerts::delete_webhook(&mut tx, team_id).await?;
    if !deleted {
        return Err(ApiError::NotFound);
    }

    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action: AuditAction::AlertWebhookDeleted,
            target: &team_id.to_string(),
            outcome: Outcome::Ok,
            details: json!({}),
        },
    )
    .await?;
    commit(tx).await?;

    Ok(StatusCode::NO_CONTENT)
}

/// Alertmanager posts here; authentication is by bearer token, not a user session.
async fn ingest(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<StatusCode> {
    let token = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.chars().count() <= 128)
        .ok_or(ApiError::Unauthenticated)?;

    let mut conn = acquire(&state.pool).await?;
    let webhook = alerts::webhook_for_token(&mut conn, token)
        .await?
        .ok_or(ApiError::Unauthenticated)?;
    drop(conn);

    let mut notification: Notification =
        serde_json::from_slice(&body).map_err(|_| ApiError::BadRequest("invalid_input"))?;
    notification
        .check()
        .map_err(|_| ApiError::BadRequest("invalid_input"))?;
    // Annotations often carry runbook or dashboard URLs with credentials; the alert table is stored, so redact before it.
    for alert in &mut notification.alerts {
        for value in alert
            .labels
            .values_mut()
            .chain(alert.annotations.values_mut())
        {
            *value = redact(value);
        }
    }

    let firing = notification.alerts.iter().any(|alert| alert.firing());
    let prepared = if firing && state.llm.is_some() {
        let connectors = available_connectors(&state.precinct(), webhook.team_id)
            .await
            .map_err(ApiError::Internal)?
            .into_iter()
            .map(|(id, _name)| id)
            .collect::<Vec<String>>();

        let toolset = snapshot_toolset(&state.precinct(), webhook.team_id, &connectors)
            .await
            .map_err(ApiError::Internal)?;
        let toolset = with_memory_tools(toolset, &connectors, basile_analyst::DECLARATION.tool_kit);
        let toolset = serde_json::to_value(toolset).map_err(|e| ApiError::Internal(e.into()))?;

        let map = map_for(&state.precinct(), &connectors)
            .await
            .map_err(ApiError::Internal)?;

        Some((connectors, toolset, map))
    } else {
        None
    };

    let mut tx = begin(&state.pool).await?;
    let new_ids = alerts::record(&mut tx, webhook.team_id, &notification.alerts).await?;

    if let (false, Some((connectors, toolset, map))) = (new_ids.is_empty(), prepared) {
        let budget = serde_json::to_value(settings::load(&mut tx).await?.budget())
            .map_err(|e| ApiError::Internal(e.into()))?;
        let new_alerts: Vec<_> = notification
            .alerts
            .iter()
            .filter(|alert| alert.firing())
            .cloned()
            .collect();
        let question_text = redact(&question(&new_alerts, QUESTION_MAX_CHARS));

        let opened = cases::open_alert(
            &mut tx,
            cases::NewAlertCase {
                team_id: webhook.team_id,
                group_key: &notification.group_key,
                question: &question_text,
                connectors: &connectors,
                created_by: webhook.created_by,
                toolset,
                budget,
                map: &map,
            },
        )
        .await?;

        match opened {
            cases::AlertCase::Opened(case, run) => {
                alerts::link_case(&mut tx, &new_ids, case.id.0).await?;
                jobs::enqueue(&mut tx, KIND, json!({ "run_id": run.id.0 }), "alertmanager").await?;
                audit::record(
                    &mut tx,
                    NewAuditEvent {
                        actor: "alertmanager",
                        actor_name: "Alertmanager",
                        action: AuditAction::CaseOpen,
                        target: &case.id.0.to_string(),
                        outcome: Outcome::Ok,
                        details: json!({ "alerts": new_ids.len() }),
                    },
                )
                .await?;
            }
            cases::AlertCase::FollowUp(case_id, run) => {
                alerts::link_case(&mut tx, &new_ids, case_id).await?;
                jobs::enqueue(&mut tx, KIND, json!({ "run_id": run.id.0 }), "alertmanager").await?;
            }
            cases::AlertCase::Busy(case_id) => {
                alerts::link_case(&mut tx, &new_ids, case_id).await?;
            }
        }
    }

    commit(tx).await?;
    Ok(StatusCode::OK)
}
