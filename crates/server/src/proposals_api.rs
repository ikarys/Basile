//! Approval queue routes. The vulnerability class is broken access control; decisions are only allowed through `policy::can`.

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::{get, put};
use basile_domain::policy::{self, Action, Scope};
use basile_domain::proposal::{
    AliasAction, AliasReview, ProposalKind, ProposalStatus, SettingChange,
};
use basile_domain::settings;
use basile_store::audit::{self, AuditAction, NewAuditEvent, Outcome};
use basile_store::{map, proposals, teams};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult};

/// Most proposals returned by one listing.
const LIST_LIMIT: i64 = 200;

#[derive(Debug, Deserialize)]
struct ListQuery {
    status: Option<String>,
    case_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
struct DecideBody {
    decision: String,
}

/// Proposal routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/proposals", get(list))
        .route("/api/proposals/{id}", put(decide))
}

/// Proposals of the teams the caller may view, plus platform ones for a platform admin.
async fn list(
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
    user: CurrentUser,
) -> ApiResult<Json<Vec<proposals::Proposal>>> {
    user.require(&state, Action::ViewPortal, Scope::Platform)
        .await?;

    if query
        .status
        .as_deref()
        .is_some_and(|status| ProposalStatus::parse(status).is_none())
    {
        return Err(ApiError::BadRequest("invalid_input"));
    }

    let mut conn = basile_store::acquire(&state.pool).await?;
    let team_ids = teams::list(&mut conn)
        .await?
        .into_iter()
        .map(|team| team.id.0)
        .filter(|id| policy::can(&user.principal, Action::ViewTeam, Scope::Team(*id)))
        .collect::<Vec<Uuid>>();
    let platform = policy::can(&user.principal, Action::ManagePlatform, Scope::Platform);

    let rows = proposals::list(
        &mut conn,
        &team_ids,
        platform,
        query.status.as_deref(),
        query.case_id,
        LIST_LIMIT,
    )
    .await?;

    Ok(Json(rows))
}

/// Approve or reject a pending proposal. Approving a Superintendent alias review or setting change
/// applies it in the same transaction; other kinds are applied by a human outside Basile.
async fn decide(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    user: CurrentUser,
    Json(body): Json<DecideBody>,
) -> ApiResult<StatusCode> {
    let status = match body.decision.as_str() {
        "approve" => ProposalStatus::Approved,
        "reject" => ProposalStatus::Rejected,
        _ => return Err(ApiError::BadRequest("invalid_input")),
    };

    let mut conn = basile_store::acquire(&state.pool).await?;
    let proposal = proposals::get(&mut conn, id).await?;
    drop(conn);

    let proposal = match proposal {
        Some(proposal) => proposal,
        None => return Err(ApiError::NotFound),
    };

    let scope = proposal.team_id.map_or(Scope::Platform, Scope::Team);
    user.require(&state, Action::DecideProposal, scope).await?;

    let mut tx = basile_store::begin(&state.pool).await?;
    let decided = proposals::decide(&mut tx, id, status, &user.principal.subject).await?;
    if !decided {
        return Err(ApiError::Conflict("already_decided"));
    }

    if status == ProposalStatus::Approved
        && ProposalKind::parse(&proposal.kind) == Some(ProposalKind::SettingChange)
    {
        let change: SettingChange = serde_json::from_value(proposal.payload.clone())
            .map_err(|e| ApiError::Internal(e.into()))?;
        // The bounds may have changed since the proposal was filed.
        if settings::check(&change.key, change.value).is_none() {
            return Err(ApiError::Conflict("setting_out_of_bounds"));
        }
        let old =
            basile_store::settings::set(&mut tx, &change.key, change.value, user.user_id).await?;
        audit::record(
            &mut tx,
            NewAuditEvent {
                actor: &user.principal.subject,
                actor_name: &user.principal.name,
                action: AuditAction::PlatformSettingUpdated,
                target: &change.key,
                outcome: Outcome::Ok,
                details: json!({ "key": change.key, "old": old, "new": change.value, "proposal": id }),
            },
        )
        .await?;
    }

    if status == ProposalStatus::Approved
        && ProposalKind::parse(&proposal.kind) == Some(ProposalKind::Superintendent)
    {
        let review: AliasReview = serde_json::from_value(proposal.payload.clone())
            .map_err(|e| ApiError::Internal(e.into()))?;
        let alias_status = match review.action {
            AliasAction::Confirm => "confirmed",
            AliasAction::Reject => "rejected",
        };
        // Dropping the transaction keeps the proposal pending when the alias is gone.
        if !map::set_status(&mut tx, review.alias_id, alias_status).await? {
            return Err(ApiError::NotFound);
        }
        audit::record(
            &mut tx,
            NewAuditEvent {
                actor: &user.principal.subject,
                actor_name: &user.principal.name,
                action: AuditAction::MapAliasUpdated,
                target: &review.alias_id.to_string(),
                outcome: Outcome::Ok,
                details: json!({ "alias_id": review.alias_id, "action": review.action.as_str() }),
            },
        )
        .await?;
    }

    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action: AuditAction::ProposalDecided,
            target: &id.to_string(),
            outcome: Outcome::Ok,
            details: json!({
                "kind": proposal.kind,
                "decision": status.as_str(),
            }),
        },
    )
    .await?;

    basile_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}
