//! Environment-map routes: discovery runs and the admin review of aliases and notes.
//!
//! A discovery case belongs to no team, so every route here is `ManagePlatform` on the
//! platform scope (broken access control; cross-team exposure is closed because a discovery
//! case is never listed or readable through a team).

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::{get, post, put};
use basile_domain::memory::{
    ENTITY_MAX_CHARS, QUERY_MAX_CHARS, RelationKind, SELECTOR_MAX_CHARS, check_entry, check_note,
};
use basile_domain::policy::{Action, Scope};
use basile_forensics::redact;
use basile_store::audit::{self, AuditAction, NewAuditEvent, Outcome};
use basile_store::cases::{self, CaseSummary};
use basile_store::{Error as StoreError, PgConnection, jobs};
use basile_store::{map, relations, settings};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult};
use basile_precinct::toolset::discovery_toolset;
use basile_precinct::worker;

/// Map routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/map/discoveries", get(list).post(start))
        .route("/api/map", get(overview))
        .route("/api/map/aliases", post(add_alias))
        .route("/api/map/aliases/{id}", put(update_alias))
        .route("/api/map/relations/{id}", put(update_relation))
        .route("/api/map/notes/{source}", put(update_note))
}

#[derive(Deserialize)]
struct StartBody {
    connectors: Vec<String>,
}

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
            .all(|id| state.mcp.snapshot().iter().any(|server| &server.id == id))
    {
        return Err(ApiError::BadRequest("invalid_input"));
    }
    if state.llm.is_none() {
        return Err(ApiError::BadRequest("llm_not_configured"));
    }
    let (toolset, unreachable) = discovery_toolset(&state.precinct(), &connectors)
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
    let mut tx = basile_store::begin(&state.pool).await?;
    let budget = settings::load(&mut tx).await?.discovery_budget();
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
    basile_store::commit(tx).await?;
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
    let mut conn = basile_store::acquire(&state.pool).await?;
    Ok(Json(cases::list_discoveries(&mut conn).await?))
}

const ORIGINS: [&str; 3] = ["manual", "learned", "discovered"];
const STATUSES: [&str; 3] = ["proposed", "confirmed", "rejected"];

#[derive(Deserialize)]
struct MapFilter {
    source: Option<String>,
    origin: Option<String>,
    status: Option<String>,
    q: Option<String>,
}

/// Aliases (filtered), every note and the configured sources, for the Map page.
async fn overview(
    State(state): State<AppState>,
    user: CurrentUser,
    Query(filter): Query<MapFilter>,
) -> ApiResult<Json<Value>> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    let known = |value: &Option<String>, allowed: &[&str]| {
        value.as_deref().is_none_or(|v| allowed.contains(&v))
    };
    let servers = state.mcp.snapshot();
    let ids: Vec<&str> = servers.iter().map(|s| s.id.as_str()).collect();
    if !known(&filter.source, &ids)
        || !known(&filter.origin, &ORIGINS)
        || !known(&filter.status, &STATUSES)
        || filter
            .q
            .as_ref()
            .is_some_and(|q| q.chars().count() > QUERY_MAX_CHARS)
    {
        return Err(ApiError::BadRequest("invalid_input"));
    }
    let q = filter.q.as_deref().filter(|q| !q.is_empty());
    let mut conn = basile_store::acquire(&state.pool).await?;
    let aliases = map::list(
        &mut conn,
        filter.source.as_deref(),
        filter.origin.as_deref(),
        filter.status.as_deref(),
        q,
    )
    .await?;
    let notes = map::all_notes(&mut conn).await?;
    let relations = relations::list(&mut conn).await?;
    let sources: Vec<Value> = state
        .mcp
        .snapshot()
        .iter()
        .map(|s| json!({ "id": s.id, "name": s.name }))
        .collect();
    Ok(Json(
        json!({ "aliases": aliases, "notes": notes, "relations": relations, "sources": sources }),
    ))
}

/// A trimmed, NUL-free, redacted copy of a text field; `None` when empty, past `max` chars
/// or holding a control character.
fn clean(value: &Value, max: usize) -> Option<String> {
    let trimmed = value.as_str()?.trim();
    // A line break would let a selector forge lines of the map shown to every team.
    if trimmed.chars().any(char::is_control) {
        return None;
    }
    let text = redact(&cases::scrub(trimmed));
    (1..=max).contains(&text.chars().count()).then_some(text)
}

async fn audit_change(
    conn: &mut PgConnection,
    user: &CurrentUser,
    action: AuditAction,
    target: &str,
    details: Value,
) -> ApiResult<()> {
    audit::record(
        conn,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action,
            target,
            outcome: Outcome::Ok,
            details,
        },
    )
    .await?;
    Ok(())
}

/// Add an alias by hand: manual and confirmed. The audit row holds the id, never the selector.
async fn add_alias(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(body): Json<Value>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    let text = |key: &str| body[key].as_str().unwrap_or_default();
    let configured: Vec<String> = state.mcp.snapshot().iter().map(|s| s.id.clone()).collect();
    let entity = cases::scrub(text("entity").trim());
    let selector = cases::scrub(text("selector").trim());
    let invalid = || ApiError::BadRequest("invalid_input");
    let kind = check_entry(
        &entity,
        text("kind"),
        text("source"),
        &selector,
        &configured,
    )
    .map_err(|_| invalid())?;
    // A redaction marker can be longer than the secret it replaces: re-check the stored form.
    let (entity, selector) = (redact(&entity), redact(&selector));
    if entity.chars().count() > ENTITY_MAX_CHARS || selector.chars().count() > SELECTOR_MAX_CHARS {
        return Err(invalid());
    }
    let mut tx = basile_store::begin(&state.pool).await?;
    let stored = map::store_alias(
        &mut tx,
        &entity,
        kind.as_str(),
        text("source"),
        &selector,
        "manual",
        "confirmed",
        None,
    )
    .await?;
    if !stored.created {
        return Err(ApiError::Conflict("already_exists"));
    }
    audit_change(
        &mut tx,
        &user,
        AuditAction::MapAliasUpdated,
        &stored.alias_id.to_string(),
        json!({ "alias_id": stored.alias_id, "action": "add" }),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": stored.alias_id }))))
}

/// Confirm, reject or correct an alias.
async fn update_alias(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<StatusCode> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    let action = body["action"].as_str().unwrap_or_default();
    let mut tx = basile_store::begin(&state.pool).await?;
    let found = match action {
        "confirm" => map::set_status(&mut tx, id, "confirmed").await?,
        "reject" => map::set_status(&mut tx, id, "rejected").await?,
        "correct" => {
            let selector = clean(&body["selector"], SELECTOR_MAX_CHARS)
                .ok_or(ApiError::BadRequest("invalid_input"))?;
            match map::correct(&mut tx, id, &selector).await {
                Ok(found) => found,
                Err(StoreError::UniqueViolation { .. }) => {
                    return Err(ApiError::Conflict("already_exists"));
                }
                Err(error) => return Err(error.into()),
            }
        }
        _ => return Err(ApiError::BadRequest("invalid_input")),
    };
    if !found {
        return Err(ApiError::NotFound);
    }
    audit_change(
        &mut tx,
        &user,
        AuditAction::MapAliasUpdated,
        &id.to_string(),
        json!({ "alias_id": id, "action": action }),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Confirm, reject or correct the kind of a relation.
async fn update_relation(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<StatusCode> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    let action = body["action"].as_str().unwrap_or_default();
    let mut tx = basile_store::begin(&state.pool).await?;
    let found = match action {
        "confirm" => relations::set_status(&mut tx, id, "confirmed").await?,
        "reject" => relations::set_status(&mut tx, id, "rejected").await?,
        "correct" => {
            let kind = body["kind"]
                .as_str()
                .and_then(RelationKind::parse)
                .ok_or(ApiError::BadRequest("invalid_input"))?;
            match relations::set_kind(&mut tx, id, kind).await {
                Ok(found) => found,
                Err(StoreError::UniqueViolation { .. }) => {
                    return Err(ApiError::Conflict("already_exists"));
                }
                Err(error) => return Err(error.into()),
            }
        }
        _ => return Err(ApiError::BadRequest("invalid_input")),
    };
    if !found {
        return Err(ApiError::NotFound);
    }
    audit_change(
        &mut tx,
        &user,
        AuditAction::MapRelationUpdated,
        &id.to_string(),
        json!({ "relation_id": id, "action": action }),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Edit a source note's text and/or review status.
async fn update_note(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(source): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<StatusCode> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    if !state.mcp.snapshot().iter().any(|s| s.id == source) {
        return Err(ApiError::NotFound);
    }
    let invalid = || ApiError::BadRequest("invalid_input");
    let text = match &body["body"] {
        Value::Null => None,
        value => {
            let text = redact(&cases::scrub(value.as_str().ok_or_else(invalid)?.trim()));
            check_note(&text).map_err(|_| invalid())?;
            Some(text)
        }
    };
    let status = match body["status"].as_str() {
        None if body["status"].is_null() => None,
        Some(s @ ("confirmed" | "rejected")) => Some(s),
        _ => return Err(invalid()),
    };
    if text.is_none() && status.is_none() {
        return Err(invalid());
    }
    let mut tx = basile_store::begin(&state.pool).await?;
    if let Some(text) = &text {
        map::set_note(
            &mut tx,
            &source,
            text,
            "manual",
            status.unwrap_or("confirmed"),
            Some(user.user_id),
        )
        .await?;
    } else if let Some(status) = status
        && !map::set_note_status(&mut tx, &source, status).await?
    {
        return Err(ApiError::NotFound);
    }
    let action = match (&text, status) {
        (Some(_), _) => "edit",
        (None, Some("rejected")) => "reject",
        _ => "confirm",
    };
    audit_change(
        &mut tx,
        &user,
        AuditAction::MapNoteUpdated,
        &source,
        json!({ "source": source, "action": action }),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}
