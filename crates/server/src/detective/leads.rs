//! The human actions on leads and evidence, and the case status route.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Json;
use basile_domain::investigation::{
    CaseStatus, LeadStatus, MAX_LEADS, Origin, can_transition, check_reason, check_title,
};
use basile_domain::policy::{Action, Scope};
use basile_forensics::redact;
use basile_precinct::leads::status_of;
use basile_store::PgConnection;
use basile_store::audit::{self, AuditAction, NewAuditEvent, Outcome};
use basile_store::cases::{self, Case};
use basile_store::leads;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult};

// ---- human actions ----
//
// Every write runs in one transaction that locks the case row first and checks the case is open
// under that lock, then reads counts and state and writes. `tool` follows the same rule, so a
// human and the agent never interleave.

const INVALID: ApiError = ApiError::BadRequest("invalid_input");
const CLOSED: ApiError = ApiError::Conflict("case_closed");

/// A checked, redacted field from a request; the refusal text is for the model, not the client.
fn field(raw: &str, check: fn(&str) -> Result<String, &'static str>) -> ApiResult<String> {
    check(&redact(&check(raw).map_err(|_| INVALID)?)).map_err(|_| INVALID)
}

/// The case, with the caller's right checked against the case's own team (never one named by
/// the client). 404 when unknown; a discovery case has no leads or status, so 400 for anyone
/// allowed to see it. `close` selects `CloseCase` over `RunTool`.
async fn acting_case(
    state: &AppState,
    user: &CurrentUser,
    id: Uuid,
    close: bool,
) -> ApiResult<Uuid> {
    let case = {
        let mut conn = basile_store::acquire(&state.pool).await?;
        cases::get(&mut conn, id).await?.ok_or(ApiError::NotFound)?
    };
    let Some(team) = case.team_id.as_ref().map(|t| t.0) else {
        user.require(state, Action::ManagePlatform, Scope::Platform)
            .await?;
        return Err(INVALID);
    };
    if close {
        let is_author = case.created_by.0 == user.user_id;
        user.require(state, Action::CloseCase, Scope::Case { team, is_author })
            .await?;
    } else {
        user.require(state, Action::RunTool, Scope::Team(team))
            .await?;
    }
    Ok(team)
}

/// Lock the case; 404 if gone, 409 `case_closed` unless open when `must_be_open`.
async fn lock_case(conn: &mut PgConnection, id: Uuid, must_be_open: bool) -> ApiResult<Case> {
    let case = cases::lock(conn, id).await?.ok_or(ApiError::NotFound)?;
    if must_be_open && &*case.status != CaseStatus::Open.as_str() {
        return Err(CLOSED);
    }
    Ok(case)
}

async fn record(
    conn: &mut PgConnection,
    user: &CurrentUser,
    action: AuditAction,
    case: Uuid,
    details: Value,
) -> ApiResult<()> {
    audit::record(
        conn,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action,
            target: &case.to_string(),
            outcome: Outcome::Ok,
            details,
        },
    )
    .await?;
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct TitleBody {
    title: String,
}

#[derive(Deserialize)]
pub(super) struct ReasonBody {
    reason: String,
}

#[derive(Deserialize)]
pub(super) struct StatusBody {
    status: String,
    retained_lead: Option<i64>,
}

/// Add a human lead. Guards stored prompt injection (the title is checked and redacted before it
/// reaches the model) and the 20-lead cap under the case lock.
pub(super) async fn add(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(body): Json<TitleBody>,
) -> ApiResult<Json<Value>> {
    acting_case(&state, &user, id, false).await?;
    let title = field(&body.title, check_title)?;
    let mut tx = basile_store::begin(&state.pool).await?;
    lock_case(&mut tx, id, true).await?;
    if leads::for_case(&mut tx, id).await?.len() >= MAX_LEADS {
        return Err(ApiError::Conflict("lead_limit"));
    }
    let lead = leads::create(&mut tx, id, &title, Origin::Human, Some(user.user_id)).await?;
    record(
        &mut tx,
        &user,
        AuditAction::LeadAdded,
        id,
        json!({ "lead_id": lead }),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(Json(json!({ "id": lead })))
}

/// Dismiss a lead of this case; the agent can no longer change or reopen it.
pub(super) async fn dismiss(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, lead_id)): Path<(Uuid, i64)>,
    Json(body): Json<ReasonBody>,
) -> ApiResult<StatusCode> {
    acting_case(&state, &user, id, false).await?;
    let reason = field(&body.reason, check_reason)?;
    let mut tx = basile_store::begin(&state.pool).await?;
    lock_case(&mut tx, id, true).await?;
    let lead = leads::get(&mut tx, lead_id)
        .await?
        .filter(|l| l.case_id.0 == id)
        .ok_or(ApiError::NotFound)?;
    if status_of(&lead) == LeadStatus::Dismissed {
        return Err(ApiError::Conflict("invalid_transition"));
    }
    leads::set_status(&mut tx, lead_id, LeadStatus::Dismissed, Some(&reason)).await?;
    record(
        &mut tx,
        &user,
        AuditAction::LeadDismissed,
        id,
        json!({ "lead_id": lead_id }),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Reject or restore one evidence row of this case (`reason` is `Some` to reject).
async fn admit(
    state: AppState,
    user: CurrentUser,
    id: Uuid,
    evidence_id: i64,
    reason: Option<String>,
) -> ApiResult<StatusCode> {
    let mut tx = basile_store::begin(&state.pool).await?;
    lock_case(&mut tx, id, true).await?;
    cases::get_evidence(&mut tx, evidence_id)
        .await?
        .filter(|e| e.case_id.0 == id)
        .ok_or(ApiError::NotFound)?;
    let rejecting = reason.is_some();
    cases::set_admission(
        &mut tx,
        evidence_id,
        !rejecting,
        reason.as_deref(),
        Some(user.user_id),
    )
    .await?;
    let action = if rejecting {
        AuditAction::EvidenceRejected
    } else {
        AuditAction::EvidenceRestored
    };
    record(
        &mut tx,
        &user,
        action,
        id,
        json!({ "evidence_id": evidence_id }),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Reject evidence: it leaves the confidence and cannot be cited.
pub(super) async fn reject(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, evidence_id)): Path<(Uuid, i64)>,
    Json(body): Json<ReasonBody>,
) -> ApiResult<StatusCode> {
    acting_case(&state, &user, id, false).await?;
    let reason = field(&body.reason, check_reason)?;
    admit(state, user, id, evidence_id, Some(reason)).await
}

/// Restore rejected evidence.
pub(super) async fn restore(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, evidence_id)): Path<(Uuid, i64)>,
) -> ApiResult<StatusCode> {
    acting_case(&state, &user, id, false).await?;
    admit(state, user, id, evidence_id, None).await
}

/// Change the case status. Closing also stops the case's run like Stop does.
pub(super) async fn status(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(body): Json<StatusBody>,
) -> ApiResult<StatusCode> {
    acting_case(&state, &user, id, true).await?;
    let to = CaseStatus::parse(&body.status).ok_or(INVALID)?;
    let mut tx = basile_store::begin(&state.pool).await?;
    let case = lock_case(&mut tx, id, false).await?;
    let from = CaseStatus::parse(&case.status).unwrap_or(CaseStatus::Open);
    if !can_transition(from, to) {
        return Err(ApiError::Conflict("invalid_transition"));
    }
    let retained = match to {
        CaseStatus::Solved | CaseStatus::Unsolved => match body.retained_lead {
            Some(lead_id) => {
                let live = leads::get(&mut tx, lead_id).await?.is_some_and(|l| {
                    l.case_id.0 == id
                        && !matches!(status_of(&l), LeadStatus::Refuted | LeadStatus::Dismissed)
                });
                if !live {
                    return Err(INVALID);
                }
                Some(lead_id)
            }
            None if to == CaseStatus::Solved => return Err(INVALID),
            None => None,
        },
        CaseStatus::Cold | CaseStatus::Archived => case.retained_lead_id.as_ref().map(|r| r.0),
        CaseStatus::Open => None,
    };
    cases::set_status(&mut tx, id, to, retained, Some(user.user_id)).await?;
    if to.is_closed()
        && let Some(run) = cases::run_for_case(&mut tx, id).await?
    {
        // A finished run answers false, which is fine here.
        cases::request_cancel(&mut tx, run.id.0).await?;
    }
    record(
        &mut tx,
        &user,
        AuditAction::CaseStatusChanged,
        id,
        json!({ "status": to.as_str(), "retained_lead": retained }),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}
