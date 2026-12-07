//! Alert ingest and webhook management.
//!
//! Guards broken authentication, broken access control, and resource exhaustion.

use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode, header::AUTHORIZATION};
use axum::routing::{get, post};
use axum::{Json, Router};
use basile_domain::alert::{Notification, question, recurrence};
use basile_domain::correlation::{co_firing, render};
use basile_domain::policy::{Action, Scope};
use basile_forensics::{cap, digest, redact};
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
use basile_store::{PgConnection, acquire, begin, commit};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};

use uuid::Uuid;

use crate::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult};

const QUESTION_MAX_CHARS: usize = 4_000;
const RECURRENCE_DAYS: i64 = 30;
// A batch can name up to 200 rules with long names; the question must stay readable.
const RECURRENCE_MAX_CHARS: usize = 2_000;
/// History the correlation analysis reads.
const CORRELATION_DAYS: i64 = 90;
/// How soon after a rule another one must start to count as firing with it.
const CORRELATION_WINDOW_MINUTES: i64 = 10;
/// Pairs shown to one alert investigation.
const CORRELATION_MAX_PAIRS: i64 = 10;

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
        .route("/api/analytics/alert-correlation", post(correlate))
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
    let prepared = if firing && state.llm.get().is_some() {
        let connectors = available_connectors(&state.precinct(), webhook.team_id)
            .await
            .map_err(ApiError::Internal)?
            .into_iter()
            .map(|(id, _name)| id)
            .collect::<Vec<String>>();

        let toolset = snapshot_toolset(&state.precinct(), webhook.team_id, &connectors, None)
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
                add_recurrence(&mut tx, webhook.team_id, case.id.0, run.id.0, &new_alerts).await?;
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
                add_recurrence(&mut tx, webhook.team_id, case_id, run.id.0, &new_alerts).await?;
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

/// Store how the batch's rules behaved over the last days, and which rules usually fire with
/// them, as evidence of the run and point the question at it: in pipeline mode the model only
/// sees what the question and the run bring.
async fn add_recurrence(
    conn: &mut PgConnection,
    team_id: Uuid,
    case_id: Uuid,
    run_id: Uuid,
    firing: &[basile_domain::alert::Alert],
) -> ApiResult<()> {
    let mut names: Vec<String> = firing
        .iter()
        .map(|alert| alert.alertname().to_string())
        .collect();
    names.sort();
    names.dedup();

    let since = OffsetDateTime::now_utc() - Duration::days(RECURRENCE_DAYS);
    let stats = alerts::rule_stats(conn, team_id, &names, since).await?;
    let pairs = alerts::co_firing_for(conn, team_id, &names, CORRELATION_MAX_PAIRS).await?;
    let text = [
        recurrence(&stats, RECURRENCE_DAYS),
        render(
            &pairs,
            &names,
            Duration::minutes(CORRELATION_WINDOW_MINUTES),
        ),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join("\n\n");
    let (raw, truncated) = cap(&text, RECURRENCE_MAX_CHARS);
    if raw.is_empty() {
        return Ok(());
    }

    let compact = digest(&raw, truncated, RECURRENCE_MAX_CHARS);
    let evidence_id = cases::add_evidence(
        conn,
        cases::NewEvidence {
            case_id,
            run_id,
            source: "basile".into(),
            tool: "alert_history".into(),
            arguments: json!({ "alertnames": names, "days": RECURRENCE_DAYS }),
            raw_sha256: format!("{:x}", Sha256::digest(raw.as_bytes())),
            raw_chars: raw.chars().count() as i64,
            truncated,
            compact,
            raw: raw.clone(),
            admission: "admitted".into(),
            via_unverified: false,
        },
    )
    .await?;

    cases::append_question(conn, run_id, &format!("\n\n[E-{evidence_id}] {raw}")).await?;
    Ok(())
}

/// Recompute, for every team, which alert rules fire together. Platform admins only: it reads
/// every team's alerts (broken access control).
// ponytail: synchronous, and a team's whole window is loaded in memory; move it to the job
// queue when one request no longer holds it.
async fn correlate(State(state): State<AppState>, user: CurrentUser) -> ApiResult<Json<Value>> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    let now = OffsetDateTime::now_utc();
    let since = now - Duration::days(CORRELATION_DAYS);
    let window = Duration::minutes(CORRELATION_WINDOW_MINUTES);
    let mut tx = begin(&state.pool).await?;
    let teams = alerts::teams_with_alerts(&mut tx, since).await?;
    let mut pairs = 0;
    for team_id in &teams {
        let firings = alerts::firings(&mut tx, *team_id, since).await?;
        let found = co_firing(&firings, window);
        alerts::replace_co_firing(&mut tx, *team_id, &found, now).await?;
        pairs += found.len();
    }
    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action: AuditAction::AlertCorrelationRun,
            target: "alert_correlation",
            outcome: Outcome::Ok,
            details: json!({
                "teams": teams.len(),
                "pairs": pairs
            }),
        },
    )
    .await?;
    commit(tx).await?;
    Ok(Json(json!({
        "teams": teams.len(),
        "pairs": pairs
    })))
}
