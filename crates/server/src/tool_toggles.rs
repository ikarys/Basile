//! The MCP tool catalog and the platform / team toggles over it.
//!
//! Two layers decide what an agent may call: the platform ceiling and, below it, each team's
//! layer. Only platform admins set either; a team layer can only narrow the ceiling, and
//! `domain::tools::effective` also enforces this at read time, so a stored layer above the
//! ceiling still grants nothing.

use std::collections::BTreeMap;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::{get, put};
use basile_connectors::mcp::McpServer;
use basile_domain::policy::{Action, Scope};
use basile_domain::tools::{self, Layer, Switches, ToolCategory};
use basile_store::audit::{AuditAction, NewAuditEvent, Outcome};
use basile_store::tool_policy::{self, ToolRow};
use basile_store::{PgConnection, audit, teams};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult};
use basile_precinct::toolset::{closed, info};

/// Longest tool name stored; the column is 255 bytes and names come from a hostile server.
const MAX_TOOL_NAME_BYTES: usize = 255;
const MAX_OVERRIDES: usize = 1000;

/// Tool catalog and toggle routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/mcp/sources", get(sources))
        .route("/api/mcp/{source}/tools", get(list_tools))
        .route("/api/mcp/{source}/policy", get(get_policy).put(put_policy))
        .route("/api/mcp/{source}/tools/{name}", put(put_tool))
}

fn invalid() -> ApiError {
    ApiError::BadRequest("invalid_input")
}

fn source(state: &AppState, id: &str) -> ApiResult<McpServer> {
    state
        .mcp
        .snapshot()
        .iter()
        .find(|server| server.id == id)
        .cloned()
        .ok_or(ApiError::NotFound)
}

/// Which sources a team may use is a platform decision, team admins included.
async fn require_platform(state: &AppState, user: &CurrentUser) -> ApiResult<()> {
    user.require(state, Action::ManagePlatform, Scope::Platform)
        .await
}

async fn require_team(conn: &mut PgConnection, id: Uuid) -> ApiResult<()> {
    teams::list(conn)
        .await?
        .iter()
        .any(|team| team.id.0 == id)
        .then_some(())
        .ok_or(ApiError::NotFound)
}

#[derive(Serialize)]
struct SourceView {
    id: String,
    name: String,
    enabled: bool,
}

/// Only enabled servers are loaded, so `enabled` is always true.
async fn sources(
    State(state): State<AppState>,
    user: CurrentUser,
) -> ApiResult<Json<Vec<SourceView>>> {
    require_platform(&state, &user).await?;
    Ok(Json(
        state
            .mcp
            .snapshot()
            .iter()
            .map(|server| SourceView {
                id: server.id.clone(),
                name: server.name.clone(),
                enabled: true,
            })
            .collect(),
    ))
}

#[derive(Deserialize)]
struct TeamQuery {
    team: Option<Uuid>,
}

#[derive(Serialize)]
struct ToolView {
    name: String,
    description: String,
    category: &'static str,
    hint_category: &'static str,
    /// The stored override, when an administrator chose a category over the hint.
    category_override: Option<&'static str>,
    reviewed: bool,
    listed: bool,
    new: bool,
    ceiling_on: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    team_on: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    effective: Option<bool>,
}

/// List the server's tools, record them in the catalog, and show how each is switched.
async fn list_tools(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(source_id): Path<String>,
    Query(query): Query<TeamQuery>,
) -> ApiResult<Json<Vec<ToolView>>> {
    require_platform(&state, &user).await?;
    let server = source(&state, &source_id)?;
    let listed = server.list_tools().await.map_err(ApiError::Internal)?;

    let mut discovered = Vec::new();
    let mut descriptions = BTreeMap::new();
    for tool in listed {
        if tool.name.is_empty() || tool.name.len() > MAX_TOOL_NAME_BYTES {
            tracing::warn!(source = %source_id, "dropped an MCP tool with an unusable name");
            continue;
        }
        discovered.push((
            tool.name.clone(),
            tools::category(tool.read_only_hint, tool.destructive_hint),
        ));
        descriptions.insert(tool.name, tool.description);
    }

    let mut conn = basile_store::acquire(&state.pool).await?;
    if let Some(team) = query.team {
        require_team(&mut conn, team).await?;
    }
    let catalog = tool_policy::sync_catalog(&mut conn, &source_id, &discovered).await?;
    let ceiling = tool_policy::layer(&mut conn, None, &source_id)
        .await?
        .unwrap_or_else(closed);
    let team = match query.team {
        Some(id) => Some(tool_policy::layer(&mut conn, Some(id), &source_id).await?),
        None => None,
    };

    let views = catalog
        .iter()
        .map(|row| {
            let category = row.category();
            let team_layer = team.as_ref().map(Option::as_ref);
            ToolView {
                name: row.name.clone(),
                description: descriptions.get(&row.name).cloned().unwrap_or_default(),
                category: category.as_str(),
                hint_category: row.hint_category.as_str(),
                category_override: row.category_override.map(ToolCategory::as_str),
                reviewed: row.reviewed,
                listed: row.listed,
                new: !row.reviewed && category != ToolCategory::Read,
                ceiling_on: ceiling.allows(&row.name, category),
                team_on: team_layer
                    .map(|layer| layer.is_some_and(|layer| layer.allows(&row.name, category))),
                effective: team_layer.map(|layer| {
                    tools::effective(
                        &info(row),
                        &ceiling,
                        layer,
                        None,
                        state.config.read_only_mode,
                    )
                }),
            }
        })
        .collect();
    Ok(Json(views))
}

#[derive(Serialize)]
struct LayerView {
    switches: SwitchesView,
    overrides: BTreeMap<String, bool>,
}

#[derive(Serialize)]
struct SwitchesView {
    read: bool,
    write: bool,
    destructive: bool,
}

/// The stored layer, so a client edits what exists instead of guessing. The ceiling falls back to
/// the all-off default; a team with no layer gets `null` (the source is not shared with it).
async fn get_policy(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(source_id): Path<String>,
    Query(query): Query<TeamQuery>,
) -> ApiResult<Json<Option<LayerView>>> {
    require_platform(&state, &user).await?;
    source(&state, &source_id)?;
    let mut conn = basile_store::acquire(&state.pool).await?;
    if let Some(team) = query.team {
        require_team(&mut conn, team).await?;
    }
    let layer = tool_policy::layer(&mut conn, query.team, &source_id).await?;
    let layer = match query.team {
        None => Some(layer.unwrap_or_else(closed)),
        Some(_) => layer,
    };
    Ok(Json(layer.map(|l| LayerView {
        switches: SwitchesView {
            read: l.switches.read,
            write: l.switches.write,
            destructive: l.switches.destructive,
        },
        overrides: l.overrides,
    })))
}

#[derive(Deserialize)]
struct SwitchesBody {
    read: bool,
    write: bool,
    destructive: bool,
}

#[derive(Deserialize)]
struct PolicyBody {
    team_id: Option<Uuid>,
    /// `null` removes the team's layer (unshares the source).
    switches: Option<SwitchesBody>,
    #[serde(default)]
    overrides: BTreeMap<String, bool>,
}

/// Refuse a team layer that turns on anything the ceiling keeps off.
fn within_ceiling(layer: &Layer, ceiling: &Layer, catalog: &[ToolRow]) -> bool {
    let switches = layer.switches;
    let cap = ceiling.switches;
    let switches_ok = (!switches.read || cap.read)
        && (!switches.write || cap.write)
        && (!switches.destructive || cap.destructive);
    switches_ok
        && layer.overrides.iter().all(|(name, on)| {
            !on || ceiling.overrides.get(name) == Some(&true)
                || catalog
                    .iter()
                    .find(|row| row.name == *name)
                    .is_some_and(|row| ceiling.allows(name, row.category()))
        })
}

/// Set the platform ceiling (no `team_id`) or one team's layer.
async fn put_policy(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(source_id): Path<String>,
    Json(body): Json<PolicyBody>,
) -> ApiResult<StatusCode> {
    require_platform(&state, &user).await?;
    source(&state, &source_id)?;
    if body.overrides.len() > MAX_OVERRIDES
        || body
            .overrides
            .keys()
            .any(|name| name.is_empty() || name.len() > MAX_TOOL_NAME_BYTES)
    {
        return Err(invalid());
    }
    let layer = body.switches.map(|s| Layer {
        switches: Switches {
            read: s.read,
            write: s.write,
            destructive: s.destructive,
        },
        overrides: body.overrides,
    });

    let mut tx = basile_store::begin(&state.pool).await?;
    match (body.team_id, &layer) {
        (None, Some(layer)) => tool_policy::set_layer(&mut tx, None, &source_id, layer).await?,
        // The ceiling is never deleted: an absent ceiling and an all-off one mean the same.
        (None, None) => return Err(invalid()),
        (Some(team), layer) => {
            require_team(&mut tx, team).await?;
            match layer {
                Some(layer) => {
                    let ceiling = tool_policy::layer(&mut tx, None, &source_id)
                        .await?
                        .unwrap_or_else(closed);
                    let catalog = tool_policy::catalog(&mut tx, &source_id).await?;
                    if !within_ceiling(layer, &ceiling, &catalog) {
                        return Err(ApiError::BadRequest("exceeds_ceiling"));
                    }
                    tool_policy::set_layer(&mut tx, Some(team), &source_id, layer).await?;
                }
                None => tool_policy::delete_layer(&mut tx, team, &source_id).await?,
            }
        }
    }
    let target = format!(
        "{source_id}/{}",
        body.team_id.map(|t| t.to_string()).unwrap_or_default()
    );
    audit_ok(
        &mut tx,
        &user,
        AuditAction::ToolPolicySet,
        &target,
        json!({
            "shared": layer.is_some(),
            "switches": layer.as_ref().map(|l| json!({
                "read": l.switches.read,
                "write": l.switches.write,
                "destructive": l.switches.destructive,
            })),
            "overrides": layer.as_ref().map_or(0, |l| l.overrides.len()),
        }),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ToolBody {
    category_override: Option<String>,
    reviewed: bool,
}

/// Set a tool's category override and review state; platform admins only.
async fn put_tool(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((source_id, name)): Path<(String, String)>,
    Json(body): Json<ToolBody>,
) -> ApiResult<StatusCode> {
    require_platform(&state, &user).await?;
    source(&state, &source_id)?;
    let category = body
        .category_override
        .as_deref()
        .map(|raw| ToolCategory::parse(raw).ok_or_else(invalid))
        .transpose()?;
    let mut tx = basile_store::begin(&state.pool).await?;
    tool_policy::catalog(&mut tx, &source_id)
        .await?
        .iter()
        .any(|row| row.name == name)
        .then_some(())
        .ok_or(ApiError::NotFound)?;
    tool_policy::set_tool(&mut tx, &source_id, &name, category, body.reviewed).await?;
    audit_ok(
        &mut tx,
        &user,
        AuditAction::ToolReviewed,
        &format!("{source_id}/{name}"),
        json!({
            "category_override": category.map(ToolCategory::as_str),
            "reviewed": body.reviewed,
        }),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether `id` is a loaded source.
pub(crate) fn source_exists(state: &AppState, id: &str) -> bool {
    state.mcp.snapshot().iter().any(|server| server.id == id)
}

/// Share a source with a team in read only. Opens read on the platform ceiling when it is still
/// off, because a team layer above the ceiling grants nothing; the ceiling's write and
/// destructive switches and its overrides are left as they are.
pub(crate) async fn share_read(
    conn: &mut PgConnection,
    user: &CurrentUser,
    team: Uuid,
    source_id: &str,
) -> ApiResult<()> {
    let mut ceiling = tool_policy::layer(conn, None, source_id)
        .await?
        .unwrap_or_else(closed);
    if !ceiling.switches.read {
        ceiling.switches.read = true;
        tool_policy::set_layer(conn, None, source_id, &ceiling).await?;
        audit_policy(conn, user, format!("{source_id}/"), &ceiling).await?;
    }
    let layer = Layer {
        switches: Switches {
            read: true,
            write: false,
            destructive: false,
        },
        overrides: BTreeMap::new(),
    };
    tool_policy::set_layer(conn, Some(team), source_id, &layer).await?;
    audit_policy(conn, user, format!("{source_id}/{team}"), &layer).await
}

async fn audit_policy(
    conn: &mut PgConnection,
    user: &CurrentUser,
    target: String,
    layer: &Layer,
) -> ApiResult<()> {
    audit_ok(
        conn,
        user,
        AuditAction::ToolPolicySet,
        &target,
        json!({
            "shared": true,
            "switches": {
                "read": layer.switches.read,
                "write": layer.switches.write,
                "destructive": layer.switches.destructive,
            },
            "overrides": layer.overrides.len(),
        }),
    )
    .await
}

async fn audit_ok(
    conn: &mut PgConnection,
    user: &CurrentUser,
    action: AuditAction,
    target: &str,
    details: serde_json::Value,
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
