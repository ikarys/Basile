//! OAuth connections of MCP sources: the Postgres credential store and the connect routes.
//! Tokens, the PKCE verifier and the client secret never leave the database except sealed, and
//! never appear in a response, a log line or an audit event.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Redirect, Response};
use axum::routing::{get, post};
use basile_connectors::mcp::OAuthCredentials;
use basile_connectors::oauth::{
    self, AuthError, CredentialRefreshGuard, CredentialStore, StoredCredentials, async_trait,
};
use basile_domain::policy::{Action, Scope};
use basile_store::audit::{self, AuditAction, NewAuditEvent, Outcome};
use basile_store::mcp_oauth::{self, OAuthClient, PendingConnect};
use basile_store::secret_box::SecretBox;
use basile_store::{PgPool, mcp_servers, teams};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::AppState;
use crate::auth::CurrentUser;
use crate::config::Config;
use crate::error::{ApiError, ApiResult};

/// The credential store of one owner of a source. `connected_by` is set only for the save that
/// ends a connect; a refresh keeps who connected.
struct PgCredentialStore {
    pool: PgPool,
    config: Arc<Config>,
    source: String,
    user: Option<Uuid>,
    connected_by: Option<Uuid>,
}

impl PgCredentialStore {
    fn secrets(&self) -> Result<&SecretBox, AuthError> {
        self.config
            .secrets
            .as_ref()
            .ok_or_else(|| store_error("SECRETS_KEY is not set"))
    }
}

fn store_error(message: &str) -> AuthError {
    AuthError::CredentialStoreError(message.to_string())
}

#[async_trait]
impl CredentialStore for PgCredentialStore {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        let mut conn = basile_store::acquire(&self.pool)
            .await
            .map_err(|_| store_error("database unavailable"))?;
        let json = mcp_oauth::token(&mut conn, self.secrets()?, &self.source, self.user)
            .await
            .map_err(|_| store_error("token unreadable"))?;
        Ok(json.and_then(|json| serde_json::from_str(&json).ok()))
    }

    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        let json = serde_json::to_string(&credentials)
            .map_err(|_| store_error("credentials do not serialize"))?;
        let mut conn = basile_store::acquire(&self.pool)
            .await
            .map_err(|_| store_error("database unavailable"))?;
        mcp_oauth::save_token(
            &mut conn,
            self.secrets()?,
            &self.source,
            self.user,
            &json,
            self.connected_by,
        )
        .await
        .map_err(|_| store_error("token not saved"))
    }

    async fn clear(&self) -> Result<(), AuthError> {
        let mut conn = basile_store::acquire(&self.pool)
            .await
            .map_err(|_| store_error("database unavailable"))?;
        mcp_oauth::delete_token(&mut conn, &self.source, self.user)
            .await
            .map(|_| ())
            .map_err(|_| store_error("token not deleted"))
    }

    async fn on_refresh_token_rejected(&self, _: &StoredCredentials) -> Result<(), AuthError> {
        tracing::warn!(source = %self.source, "oauth refresh rejected; reconnect needed");
        let mut conn = basile_store::acquire(&self.pool)
            .await
            .map_err(|_| store_error("database unavailable"))?;
        mcp_oauth::mark_needs_reconnect(&mut conn, &self.source, self.user)
            .await
            .map_err(|_| store_error("token not marked"))
    }

    async fn acquire_refresh_guard(&self) -> Result<Option<CredentialRefreshGuard>, AuthError> {
        let tx = mcp_oauth::lock_refresh(&self.pool, &self.source, self.user)
            .await
            .map_err(|_| store_error("refresh lock unavailable"))?;
        Ok(Some(CredentialRefreshGuard::new(tx)))
    }
}

/// The credential stores of an OAuth source, one per owner.
pub fn credentials(state: &AppState, source: &str) -> OAuthCredentials {
    let (pool, config, source) = (state.pool.clone(), state.config.clone(), source.to_string());
    Arc::new(move |user| {
        Arc::new(PgCredentialStore {
            pool: pool.clone(),
            config: config.clone(),
            source: source.clone(),
            user,
            connected_by: None,
        })
    })
}

/// OAuth connect routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/mcp-oauth", get(statuses))
        .route("/api/mcp-oauth/callback", get(callback))
        .route("/api/mcp-servers/{id}/oauth/start", post(start))
        .route(
            "/api/mcp-servers/{id}/oauth/{owner}",
            axum::routing::delete(disconnect),
        )
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Owner {
    /// The shared token every run may use.
    Source,
    /// The caller's own token.
    Me,
}

impl Owner {
    fn user(self, user: &CurrentUser) -> Option<Uuid> {
        match self {
            Owner::Source => None,
            Owner::Me => Some(user.user_id),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Owner::Source => "source",
            Owner::Me => "me",
        }
    }
}

/// `source` needs `ManagePlatform`; `me` needs `RunTool` on a team that offers the source, since
/// that token is used only in that person's runs.
async fn authorize(
    state: &AppState,
    user: &CurrentUser,
    source: &str,
    owner: Owner,
) -> ApiResult<()> {
    if owner == Owner::Source {
        return user
            .require(state, Action::ManagePlatform, Scope::Platform)
            .await;
    }
    let team_ids: Vec<Uuid> = {
        let mut conn = basile_store::acquire(&state.pool).await?;
        teams::list(&mut conn)
            .await?
            .into_iter()
            .map(|team| team.id.0)
            .collect()
    };
    let precinct = state.precinct();
    for team_id in team_ids {
        if !basile_domain::policy::can(&user.principal, Action::RunTool, Scope::Team(team_id)) {
            continue;
        }
        let offered = basile_precinct::toolset::available_connectors(&precinct, team_id)
            .await
            .map_err(ApiError::Internal)?;
        if offered.iter().any(|(id, _)| id == source) {
            return Ok(());
        }
    }
    user.require(state, Action::ManagePlatform, Scope::Platform)
        .await
}

/// A path on Basile: one leading slash, no scheme, no host, no backslash (which browsers read as
/// a slash), no control character. Guards the callback against an open redirect.
fn local_path(return_to: &str) -> bool {
    return_to.starts_with('/')
        && !return_to.starts_with("//")
        && return_to.len() <= 512
        && !return_to
            .chars()
            .any(|c| c == '\\' || c.is_control() || c.is_whitespace())
}

fn redirect_uri(state: &AppState) -> String {
    format!(
        "{}/api/mcp-oauth/callback",
        state.config.public_url.trim_end_matches('/')
    )
}

fn state_hash(state: &str) -> String {
    format!("{:x}", Sha256::digest(state.as_bytes()))
}

fn secrets(state: &AppState) -> ApiResult<&SecretBox> {
    state
        .config
        .secrets
        .as_ref()
        .ok_or(ApiError::BadRequest("secrets_key_missing"))
}

/// The stored OAuth source `id`; file sources and header sources have no connect.
async fn oauth_source(state: &AppState, id: &str) -> ApiResult<mcp_servers::McpServer> {
    let mut conn = basile_store::acquire(&state.pool).await?;
    let row = mcp_servers::get(&mut conn, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if &*row.auth != "oauth" {
        return Err(ApiError::BadRequest("not_oauth"));
    }
    Ok(row)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartBody {
    owner: Owner,
    return_to: String,
}

/// Start a connect: register a client when none is stored, record the pending state, and
/// return the authorization URL the browser goes to.
async fn start(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<StartBody>,
) -> ApiResult<Json<Value>> {
    authorize(&state, &user, &id, body.owner).await?;
    if !local_path(&body.return_to) {
        return Err(ApiError::BadRequest("invalid_input"));
    }
    let secrets = secrets(&state)?;
    let row = oauth_source(&state, &id).await?;
    let stored = {
        let mut conn = basile_store::acquire(&state.pool).await?;
        mcp_oauth::client(&mut conn, secrets, &id).await?
    };
    let client = stored.map(|c| oauth::Client {
        client_id: c.client_id,
        client_secret: c.client_secret,
        scopes: c.scopes,
    });
    let started = oauth::start(&row.url, &redirect_uri(&state), client)
        .await
        .map_err(|error| {
            tracing::warn!(source = %id, error = %error, "oauth connect could not start");
            ApiError::BadRequest("oauth_unavailable")
        })?;
    let mut tx = basile_store::begin(&state.pool).await?;
    if let Some(registered) = started.registered {
        let client = OAuthClient {
            client_id: registered.client_id,
            client_secret: registered.client_secret,
            scopes: registered.scopes,
        };
        mcp_oauth::set_client(&mut tx, secrets, &id, &client).await?;
    }
    mcp_oauth::insert_state(
        &mut tx,
        secrets,
        &state_hash(&started.state),
        &PendingConnect {
            source_id: id,
            owner: body.owner.user(&user),
            started_by: user.user_id,
            pkce: started.pending,
            return_to: body.return_to,
        },
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(Json(
        json!({ "authorization_url": started.authorization_url }),
    ))
}

#[derive(Deserialize)]
struct CallbackQuery {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    iss: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// The authorization server sends the browser back here. The state is taken once whatever the
/// outcome, and only by the user who started the connect (CSRF: a link with someone else's
/// state cannot plant a token on the victim's account).
async fn callback(
    State(state): State<AppState>,
    user: CurrentUser,
    Query(query): Query<CallbackQuery>,
) -> ApiResult<Response> {
    let raw_state = query.state.as_deref().unwrap_or("");
    if raw_state.is_empty() || raw_state.len() > 512 {
        return Err(ApiError::BadRequest("invalid_input"));
    }
    let secrets = secrets(&state)?;
    let pending = {
        let mut conn = basile_store::acquire(&state.pool).await?;
        mcp_oauth::take_state(&mut conn, secrets, &state_hash(raw_state)).await?
    };
    let Some(pending) = pending.filter(|p| p.started_by == user.user_id) else {
        return Err(ApiError::BadRequest("oauth_state_invalid"));
    };
    let back = |outcome: &str| {
        let separator = if pending.return_to.contains('?') {
            '&'
        } else {
            '?'
        };
        Redirect::to(&format!("{}{separator}oauth={outcome}", pending.return_to)).into_response()
    };
    let owner = if pending.owner.is_some() {
        "me"
    } else {
        "source"
    };
    let code = match (query.error, query.code) {
        (None, Some(code)) if !code.is_empty() && code.len() <= 4096 => code,
        _ => {
            let action = AuditAction::McpOauthConnected;
            audit_event(
                &state,
                &user,
                action,
                &pending.source_id,
                owner,
                Outcome::Error,
            )
            .await?;
            return Ok(back("denied"));
        }
    };
    let connected = finish(
        &state,
        &user,
        &pending,
        (&code, raw_state, query.iss.as_deref()),
    )
    .await;
    let outcome = if connected.is_ok() {
        Outcome::Ok
    } else {
        Outcome::Error
    };
    let action = AuditAction::McpOauthConnected;
    audit_event(&state, &user, action, &pending.source_id, owner, outcome).await?;
    match connected {
        Ok(()) => {
            reset_sessions(&state, &pending.source_id).await;
            Ok(back("connected"))
        }
        Err(error) => {
            tracing::warn!(source = %pending.source_id, error = %error, "oauth connect failed");
            Ok(back("failed"))
        }
    }
}

async fn finish(
    state: &AppState,
    user: &CurrentUser,
    pending: &PendingConnect,
    callback: (&str, &str, Option<&str>),
) -> anyhow::Result<()> {
    let secrets = state
        .config
        .secrets
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("SECRETS_KEY is not set"))?;
    let (row, client) = {
        let mut conn = basile_store::acquire(&state.pool).await?;
        let row = mcp_servers::get(&mut conn, &pending.source_id)
            .await?
            .filter(|row| &*row.auth == "oauth")
            .ok_or_else(|| anyhow::anyhow!("source gone or no longer oauth"))?;
        let client = mcp_oauth::client(&mut conn, secrets, &pending.source_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("no registered client"))?;
        (row, client)
    };
    let store = Arc::new(PgCredentialStore {
        pool: state.pool.clone(),
        config: state.config.clone(),
        source: pending.source_id.clone(),
        user: pending.owner,
        connected_by: Some(user.user_id),
    });
    oauth::finish(
        &row.url,
        &redirect_uri(state),
        &oauth::Client {
            client_id: client.client_id,
            client_secret: client.client_secret,
            scopes: client.scopes,
        },
        &pending.pkce,
        callback,
        store,
    )
    .await
}

async fn audit_event(
    state: &AppState,
    user: &CurrentUser,
    action: AuditAction,
    source: &str,
    owner: &str,
    outcome: Outcome,
) -> ApiResult<()> {
    let mut conn = basile_store::acquire(&state.pool).await?;
    audit::record(
        &mut conn,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action,
            target: source,
            outcome,
            details: json!({ "source": source, "owner": owner }),
        },
    )
    .await?;
    Ok(())
}

/// Open sessions keep the old token; the next call opens one with the new connection.
async fn reset_sessions(state: &AppState, source: &str) {
    if let Some(server) = state.mcp.snapshot().iter().find(|s| s.id == source) {
        server.reset().await;
    }
}

/// Delete a token: the source token (`source`, platform admins) or the caller's own (`me`).
async fn disconnect(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, owner)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let owner = match owner.as_str() {
        "source" => Owner::Source,
        "me" => Owner::Me,
        _ => return Err(ApiError::NotFound),
    };
    if owner == Owner::Source {
        user.require(&state, Action::ManagePlatform, Scope::Platform)
            .await?;
    }
    let deleted = {
        let mut conn = basile_store::acquire(&state.pool).await?;
        mcp_oauth::delete_token(&mut conn, &id, owner.user(&user)).await?
    };
    if !deleted {
        return Err(ApiError::NotFound);
    }
    audit_event(
        &state,
        &user,
        AuditAction::McpOauthDisconnected,
        &id,
        owner.as_str(),
        Outcome::Ok,
    )
    .await?;
    reset_sessions(&state, &id).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Per OAuth source: whether the shared token is connected and whether the caller has their
/// own. Never a token.
async fn statuses(State(state): State<AppState>, user: CurrentUser) -> ApiResult<Json<Value>> {
    user.require(&state, Action::ViewPortal, Scope::Platform)
        .await?;
    let mut conn = basile_store::acquire(&state.pool).await?;
    let rows = mcp_oauth::statuses(&mut conn, user.user_id).await?;
    let out: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            json!({
                "source_id": row.source_id,
                "owner": if row.user_id.is_some() { "me" } else { "source" },
                "connected_by": row.connected_by,
                "connected_at": row.connected_at,
                "needs_reconnect": row.needs_reconnect,
            })
        })
        .collect();
    Ok(Json(json!(out)))
}

#[cfg(test)]
mod tests {
    use super::local_path;

    #[test]
    fn return_to_must_be_a_local_path() {
        assert!(local_path("/sources"));
        assert!(local_path("/cases/1?tab=chat"));
        for refused in [
            "https://evil.example/",
            "//evil.example/",
            "/\\evil.example",
            "evil.example",
            "",
            "/a\nb",
            "javascript:alert(1)",
        ] {
            assert!(!local_path(refused), "{refused}");
        }
    }
}
