//! MCP server routes. Every route is `ManagePlatform` on the platform scope. File servers are
//! listed but read only; database servers are created, edited and deleted here. A server with a
//! `rest` declaration is a REST source. No response, log line or audit event carries an API key.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::{get, post, put};
use basile_connectors::mcp::{self, FanOut, McpServer};
use basile_connectors::rest::RestApi;
use basile_domain::policy::{Action, Scope};
use basile_store::audit::{self, AuditAction, NewAuditEvent, Outcome};
use basile_store::mcp_servers::{self, KeyChange, NewServer, ServerUpdate};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult};

/// MCP server routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/mcp-servers", get(list).post(create))
        .route("/api/mcp-servers/test", post(test))
        .route("/api/mcp-servers/{id}", put(update).delete(remove))
        .route("/api/catalogue", get(catalogue))
}

/// The shipped read-only connectors; enabling one is a `POST /api/mcp-servers` with its `rest`.
async fn catalogue(
    State(state): State<AppState>,
    user: CurrentUser,
) -> ApiResult<Json<&'static [basile_connectors::catalogue::Entry]>> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    Ok(Json(basile_connectors::catalogue::entries()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerForm {
    id: String,
    name: String,
    url: String,
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(default)]
    allowed_tools: Option<Vec<String>>,
    #[serde(default)]
    fan_out: Option<FanOut>,
    #[serde(default)]
    rest: Option<RestApi>,
    #[serde(default)]
    api_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerEdit {
    name: String,
    url: String,
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(default)]
    allowed_tools: Option<Vec<String>>,
    #[serde(default)]
    fan_out: Option<FanOut>,
    #[serde(default)]
    rest: Option<RestApi>,
    #[serde(default)]
    api_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TestForm {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    rest: Option<RestApi>,
    #[serde(default)]
    api_key: Option<String>,
}

fn yes() -> bool {
    true
}

fn check(
    id: &str,
    name: &str,
    url: &str,
    allowed_tools: Option<&[String]>,
    fan_out: Option<&FanOut>,
    rest: Option<&RestApi>,
) -> ApiResult<()> {
    let invalid = || ApiError::BadRequest("invalid_input");
    if !mcp::valid_id(id) {
        return Err(invalid());
    }
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 255 {
        return Err(invalid());
    }
    check_url(url).map_err(|_| invalid())?;
    if let Some(tools) = allowed_tools {
        if tools.len() > 500 {
            return Err(invalid());
        }
        for tool in tools {
            if tool.is_empty() || tool.chars().count() > 255 {
                return Err(invalid());
            }
        }
    }
    if fan_out.is_some_and(|f| mcp::check_fan_out(f).is_err()) {
        return Err(invalid());
    }
    // SSRF: the operator's paths are the only ones a REST source requests under its URL.
    if rest.is_some_and(|r| r.check().is_err()) {
        return Err(invalid());
    }
    Ok(())
}

fn check_url(url: &str) -> ApiResult<()> {
    let invalid = || ApiError::BadRequest("invalid_input");
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(invalid());
    }
    if url.chars().count() > 2048 {
        return Err(invalid());
    }
    if url
        .chars()
        .any(|c| c.is_ascii_control() || c.is_ascii_whitespace())
    {
        return Err(invalid());
    }
    Ok(())
}

fn check_key(key: &str) -> ApiResult<()> {
    if key.chars().count() > 4096 || key.chars().any(|c| c.is_ascii_control()) {
        return Err(ApiError::BadRequest("invalid_input"));
    }
    Ok(())
}

fn seal(state: &AppState, id: &str, key: &str) -> ApiResult<Vec<u8>> {
    let secrets = state
        .config
        .secrets
        .as_ref()
        .ok_or(ApiError::BadRequest("secrets_key_missing"))?;
    Ok(secrets.seal(id, key))
}

async fn list(State(state): State<AppState>, user: CurrentUser) -> ApiResult<Json<Vec<Value>>> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    let mut conn = basile_store::acquire(&state.pool).await?;
    let rows = mcp_servers::list(&mut conn).await?;
    let mut out = Vec::new();
    for server in state
        .mcp
        .snapshot()
        .iter()
        .filter(|s| state.mcp.is_file(&s.id))
    {
        out.push(json!({
            "id": server.id,
            "name": server.name,
            "url": server.url,
            "enabled": true,
            "allowed_tools": server.allowed_tools(),
            "fan_out": server.fan_out(),
            "api_key_configured": server.has_token(),
            "kind": if server.is_rest() { "rest" } else { "mcp" },
            "rest": null,
            "source": "file",
        }));
    }
    for row in rows {
        let allowed_tools = row.allowed_tools.as_ref().map(|j| j.0.clone());
        let fan_out = row.fan_out.as_ref().map(|j| j.0.clone());
        out.push(json!({
            "id": row.id.to_string(),
            "name": row.name,
            "url": row.url,
            "enabled": row.enabled.0,
            "allowed_tools": allowed_tools,
            "fan_out": fan_out,
            "api_key_configured": row.api_key.is_some(),
            "kind": if row.rest.is_some() { "rest" } else { "mcp" },
            "rest": row.rest.as_ref().map(|j| j.0.clone()),
            "source": "database",
        }));
    }
    Ok(Json(out))
}

async fn create(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(form): Json<ServerForm>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    let name = form.name.trim();
    check(
        &form.id,
        name,
        &form.url,
        form.allowed_tools.as_deref(),
        form.fan_out.as_ref(),
        form.rest.as_ref(),
    )?;
    if state.mcp.is_file(&form.id) {
        return Err(ApiError::Conflict("already_exists"));
    }
    let key = match form.api_key {
        Some(ref key) if !key.is_empty() => {
            check_key(key)?;
            Some(seal(&state, &form.id, key)?)
        }
        _ => None,
    };
    let has_key = key.is_some();
    let rest = form
        .rest
        .as_ref()
        .map(|rest| serde_json::to_value(rest).expect("RestApi always serializes"));
    let fan_out = form
        .fan_out
        .as_ref()
        .map(|fan_out| serde_json::to_value(fan_out).expect("FanOut always serializes"));
    let mut tx = basile_store::begin(&state.pool).await?;
    let inserted = mcp_servers::insert(
        &mut tx,
        &NewServer {
            id: &form.id,
            name,
            url: &form.url,
            enabled: form.enabled,
            allowed_tools: form.allowed_tools.as_deref(),
            fan_out: fan_out.as_ref(),
            rest: rest.as_ref(),
            api_key: key,
        },
        user.user_id,
    )
    .await?;
    if !inserted {
        return Err(ApiError::Conflict("already_exists"));
    }
    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action: AuditAction::McpServerCreated,
            target: &form.id,
            outcome: Outcome::Ok,
            details: json!({
                "id": form.id,
                "name": name,
                "url": form.url,
                "enabled": form.enabled,
                "fan_out": fan_out,
                "kind": if rest.is_some() { "rest" } else { "mcp" },
                "api_key": if has_key { "set" } else { "none" },
            }),
        },
    )
    .await?;
    basile_store::commit(tx).await?;
    reload_now(&state).await;
    let view = json!({
        "id": form.id,
        "name": name,
        "url": form.url,
        "enabled": form.enabled,
        "allowed_tools": form.allowed_tools,
        "fan_out": fan_out,
        "api_key_configured": has_key,
        "kind": if rest.is_some() { "rest" } else { "mcp" },
        "rest": rest,
        "source": "database",
    });
    Ok((StatusCode::CREATED, Json(view)))
}

async fn update(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<ServerEdit>,
) -> ApiResult<StatusCode> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    if state.mcp.is_file(&id) {
        return Err(ApiError::Conflict("declared_in_file"));
    }
    let name = body.name.trim();
    check(
        &id,
        name,
        &body.url,
        body.allowed_tools.as_deref(),
        body.fan_out.as_ref(),
        body.rest.as_ref(),
    )?;
    let key_change = match body.api_key {
        None => KeyChange::Keep,
        Some(ref key) if key.is_empty() => KeyChange::Remove,
        Some(key) => {
            check_key(&key)?;
            KeyChange::Set(seal(&state, &id, &key)?)
        }
    };
    let key_status = match &key_change {
        KeyChange::Keep => "kept",
        KeyChange::Remove => "removed",
        KeyChange::Set(_) => "replaced",
    };
    let rest = body
        .rest
        .as_ref()
        .map(|rest| serde_json::to_value(rest).expect("RestApi always serializes"));
    let fan_out = body
        .fan_out
        .as_ref()
        .map(|fan_out| serde_json::to_value(fan_out).expect("FanOut always serializes"));
    let mut tx = basile_store::begin(&state.pool).await?;
    let updated = mcp_servers::update(
        &mut tx,
        &id,
        &ServerUpdate {
            name,
            url: &body.url,
            enabled: body.enabled,
            allowed_tools: body.allowed_tools.as_deref(),
            fan_out: fan_out.as_ref(),
            rest: rest.as_ref(),
            api_key: key_change,
        },
    )
    .await?;
    if !updated {
        return Err(ApiError::NotFound);
    }
    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action: AuditAction::McpServerUpdated,
            target: &id,
            outcome: Outcome::Ok,
            details: json!({
                "id": id,
                "name": name,
                "url": body.url,
                "enabled": body.enabled,
                "fan_out": fan_out,
                "kind": if rest.is_some() { "rest" } else { "mcp" },
                "api_key": key_status,
            }),
        },
    )
    .await?;
    basile_store::commit(tx).await?;
    reload_now(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    if state.mcp.is_file(&id) {
        return Err(ApiError::Conflict("declared_in_file"));
    }
    let mut tx = basile_store::begin(&state.pool).await?;
    let deleted = mcp_servers::delete(&mut tx, &id).await?;
    if !deleted {
        return Err(ApiError::NotFound);
    }
    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action: AuditAction::McpServerDeleted,
            target: &id,
            outcome: Outcome::Ok,
            details: json!({ "id": id }),
        },
    )
    .await?;
    basile_store::commit(tx).await?;
    reload_now(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn test(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(form): Json<TestForm>,
) -> ApiResult<Json<Value>> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    let id = form.id.filter(|s| !s.is_empty());
    let url = form.url.filter(|s| !s.is_empty());
    let key = form.api_key.filter(|s| !s.is_empty());
    let server = match (url, id) {
        (Some(url), _) => {
            check_url(&url)?;
            if let Some(ref key) = key {
                check_key(key)?;
            }
            let server = McpServer::new("test".into(), "test".into(), url, key, None, None);
            match form.rest {
                Some(rest) => server
                    .with_rest(rest)
                    .map_err(|_| ApiError::BadRequest("invalid_input"))?,
                None => server,
            }
        }
        // A stored key is bound to its stored URL, so a form URL never reuses it.
        (None, Some(id)) => state
            .mcp
            .snapshot()
            .iter()
            .find(|s| s.id == id)
            .cloned()
            .ok_or(ApiError::NotFound)?,
        _ => return Err(ApiError::BadRequest("invalid_input")),
    };
    match server.list_tools().await {
        Ok(tools) => {
            let mut names: Vec<String> = tools.into_iter().map(|tool| tool.name).collect();
            names.sort();
            Ok(Json(json!({ "ok": true, "tools": names })))
        }
        Err(error) => Ok(Json(json!({
            "ok": false,
            "tools": [],
            "error": crate::connections::short_error(&error),
        }))),
    }
}

async fn reload_now(state: &AppState) {
    if let Err(error) = crate::mcp_reload::reload(state).await {
        tracing::warn!(%error, "mcp servers reload failed");
    }
}
