//! MCP server routes. Every route is `ManagePlatform` on the platform scope. File servers are
//! listed but read only; database servers are created, edited and deleted here. No response, log
//! line or audit event carries a header value.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::{get, post, put};
use basile_connectors::mcp::{self, FanOut, McpServer};
use basile_domain::headers::Header;
use basile_domain::policy::{Action, Scope};
use basile_store::audit::{self, AuditAction, NewAuditEvent, Outcome};
use basile_store::mcp_servers::{self, HeadersChange, NewServer, ServerUpdate};
use basile_store::secret_box::SecretBox;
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

/// The shipped read-only connectors; enabling one is a `POST /api/mcp-servers` with its URL and
/// header values.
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
    headers: Vec<Header>,
    /// Authenticate with OAuth (connected afterwards) instead of headers.
    #[serde(default)]
    oauth: bool,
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
    /// `None` keeps the stored headers.
    #[serde(default)]
    headers: Option<Vec<Header>>,
    /// `None` keeps the stored mode. Changing it drops the OAuth client and tokens.
    #[serde(default)]
    oauth: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TestForm {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    headers: Vec<Header>,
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

fn check_headers(headers: &[Header]) -> ApiResult<()> {
    let invalid = || ApiError::BadRequest("invalid_input");
    if headers.len() > 16 {
        return Err(invalid());
    }
    for header in headers {
        if header.name.chars().count() > 128 || header.value.chars().count() > 4096 {
            return Err(invalid());
        }
    }
    basile_domain::headers::check(headers).map_err(ApiError::BadRequest)
}

fn secrets(state: &AppState) -> ApiResult<&SecretBox> {
    state
        .config
        .secrets
        .as_ref()
        .ok_or(ApiError::BadRequest("secrets_key_missing"))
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
            "header_names": server.header_names(),
            "auth": "headers",
            "source": "file",
        }));
    }
    for row in rows {
        let allowed_tools = row.allowed_tools.as_ref().map(|j| j.0.clone());
        let fan_out = row.fan_out.as_ref().map(|j| j.0.clone());
        let (header_names, headers_unreadable) = match (&row.headers, state.config.secrets.as_ref())
        {
            (None, _) => (Vec::new(), false),
            (Some(bytes), Some(secrets)) => {
                match basile_store::mcp_servers::open_headers(
                    secrets,
                    &row.id.to_string(),
                    &bytes.0,
                ) {
                    Ok(headers) => (headers.iter().map(|h| h.name.clone()).collect(), false),
                    Err(_) => (Vec::new(), true),
                }
            }
            (Some(_), None) => (Vec::new(), true),
        };
        out.push(json!({
            "id": row.id.to_string(),
            "name": row.name,
            "url": row.url,
            "enabled": row.enabled.0,
            "allowed_tools": allowed_tools,
            "fan_out": fan_out,
            "header_names": header_names,
            "headers_unreadable": headers_unreadable,
            "auth": row.auth.to_string(),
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
    )?;
    if state.mcp.is_file(&form.id) {
        return Err(ApiError::Conflict("already_exists"));
    }
    if form.oauth && !form.headers.is_empty() {
        return Err(ApiError::BadRequest("invalid_input"));
    }
    let headers =
        basile_domain::headers::merge(&[], &form.headers).map_err(ApiError::BadRequest)?;
    check_headers(&headers)?;
    let sealed = if headers.is_empty() {
        None
    } else {
        Some(basile_store::mcp_servers::seal_headers(
            secrets(&state)?,
            &form.id,
            &headers,
        ))
    };
    let header_names: Vec<String> = form.headers.iter().map(|h| h.name.clone()).collect();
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
            headers: sealed,
            oauth: form.oauth,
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
                "headers": header_names,
                "oauth": form.oauth,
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
        "header_names": header_names,
        "auth": if form.oauth { "oauth" } else { "headers" },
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
    )?;
    let current = {
        let mut conn = basile_store::acquire(&state.pool).await?;
        mcp_servers::get(&mut conn, &id)
            .await?
            .ok_or(ApiError::NotFound)?
    };
    let oauth = body.oauth.unwrap_or(&*current.auth == "oauth");
    if oauth && body.headers.as_ref().is_some_and(|h| !h.is_empty()) {
        return Err(ApiError::BadRequest("invalid_input"));
    }
    // Read the submitted names before the match moves `body.headers` out of the body.
    let header_names: Vec<String> = body
        .headers
        .as_ref()
        .map(|headers| headers.iter().map(|h| h.name.clone()).collect())
        .unwrap_or_default();
    let headers_change = match body.headers {
        // An OAuth source sends no headers.
        _ if oauth => HeadersChange::Remove,
        None => HeadersChange::Keep,
        Some(edit) => {
            let stored = match (&current.headers, state.config.secrets.as_ref()) {
                (None, _) => Vec::new(),
                (Some(bytes), Some(secrets)) => {
                    basile_store::mcp_servers::open_headers(secrets, &id, &bytes.0)
                        .map_err(|_| ApiError::BadRequest("headers_unreadable"))?
                }
                (Some(_), None) => {
                    return Err(ApiError::BadRequest("headers_unreadable"));
                }
            };
            let merged =
                basile_domain::headers::merge(&stored, &edit).map_err(ApiError::BadRequest)?;
            check_headers(&merged)?;
            if merged.is_empty() {
                HeadersChange::Remove
            } else {
                HeadersChange::Set(basile_store::mcp_servers::seal_headers(
                    secrets(&state)?,
                    &id,
                    &merged,
                ))
            }
        }
    };
    let headers_status = match &headers_change {
        HeadersChange::Keep => "kept",
        HeadersChange::Remove => "removed",
        HeadersChange::Set(_) => "replaced",
    };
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
            headers: headers_change,
            oauth,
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
                "headers": header_names,
                "headers_change": headers_status,
                "oauth": oauth,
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
    let server = match (url, id) {
        (Some(url), _) => {
            check_url(&url)?;
            let headers =
                basile_domain::headers::merge(&[], &form.headers).map_err(ApiError::BadRequest)?;
            check_headers(&headers)?;
            McpServer::new("test".into(), "test".into(), url, headers, None, None)
        }
        // A stored source's secrets are bound to its stored URL, so a form URL never reuses them.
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
        // A source that publishes OAuth metadata can be switched to OAuth instead of headers.
        Err(error) => Ok(Json(json!({
            "ok": false,
            "tools": [],
            "error": crate::connections::short_error(&error),
            "oauth_available": !server.is_oauth()
                && basile_connectors::oauth::offered(&server.url).await,
        }))),
    }
}

async fn reload_now(state: &AppState) {
    if let Err(error) = crate::mcp_reload::reload(state).await {
        tracing::warn!(%error, "mcp servers reload failed");
    }
}
