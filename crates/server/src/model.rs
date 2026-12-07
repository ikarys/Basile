//! The model connection: where it comes from, the slot every reader takes it from, and the
//! admin routes that set it. The API key is sealed at rest and never returned, logged or audited.

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::get;
use basile_connectors::llm::Llm;
use basile_domain::policy::{Action, Scope};
use basile_store::audit::{self, AuditAction, NewAuditEvent, Outcome};
use basile_store::llm_setting::{self, KeyChange, LlmSetting};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::{Arc, RwLock};

use crate::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult};

/// The current client, replaced at runtime when the connection changes.
#[derive(Clone, Default)]
pub struct LlmSlot(Arc<RwLock<Option<Arc<Llm>>>>);

impl LlmSlot {
    pub fn new(llm: Option<Arc<Llm>>) -> Self {
        Self(Arc::new(RwLock::new(llm)))
    }

    /// The client to use now; take it again for every call so a change applies to the next one.
    pub fn get(&self) -> Option<Arc<Llm>> {
        self.0.read().expect("llm slot lock").clone()
    }

    pub fn set(&self, llm: Option<Arc<Llm>>) {
        *self.0.write().expect("llm slot lock") = llm;
    }
}

/// Routes of the model connection.
pub fn routes() -> Router<AppState> {
    Router::new().route("/api/model", get(show).put(save))
}

/// Replace the client with the stored connection. Does nothing when the environment configures
/// the model: the slot was filled at startup and the table is ignored. A row whose key cannot be
/// opened (no `SECRETS_KEY`, wrong key) leaves AI off with a warning that names no secret.
pub async fn reload(state: &AppState) -> anyhow::Result<()> {
    if state.config.llm.is_some() {
        return Ok(());
    }
    let mut conn = basile_store::acquire(&state.pool).await?;
    let row = llm_setting::get(&mut conn).await?;
    state.llm.set(row.and_then(|row| client(state, &row)));
    Ok(())
}

/// Reload every 30 s so every pod picks up the writes made on another one.
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let period = std::time::Duration::from_secs(30);
        // The caller reloads once at startup; the first tick comes one period later.
        let mut interval = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        loop {
            interval.tick().await;
            if let Err(error) = reload(&state).await {
                tracing::warn!(%error, "model reload failed");
            }
        }
    });
}

fn client(state: &AppState, row: &LlmSetting) -> Option<Arc<Llm>> {
    let api_key = match (&row.api_key, state.config.secrets.as_ref()) {
        (None, _) => None,
        (Some(sealed), Some(secrets)) => match llm_setting::open_key(secrets, &sealed.0) {
            Ok(key) => Some(key),
            Err(_) => {
                tracing::warn!("model left off: its api key cannot be opened");
                return None;
            }
        },
        (Some(_), None) => {
            tracing::warn!("model left off: its api key needs SECRETS_KEY");
            return None;
        }
    };
    let config =
        state
            .config
            .llm_tuning
            .config(row.base_url.to_string(), row.model.to_string(), api_key);
    Some(Arc::new(Llm::new(config)))
}

async fn show(State(state): State<AppState>, user: CurrentUser) -> ApiResult<Json<Value>> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    let (source, base_url, model, has_api_key) = match state.config.llm.as_ref() {
        Some(llm) => (
            "environment",
            Some(llm.base_url.clone()),
            Some(llm.model.clone()),
            llm.api_key.is_some(),
        ),
        None => {
            let mut conn = basile_store::acquire(&state.pool).await?;
            match llm_setting::get(&mut conn).await? {
                Some(row) => (
                    "database",
                    Some(row.base_url.to_string()),
                    Some(row.model.to_string()),
                    row.api_key.is_some(),
                ),
                None => ("none", None, None, false),
            }
        }
    };
    Ok(Json(json!({
        "source": source,
        "base_url": base_url,
        "model": model,
        "has_api_key": has_api_key,
        "can_store_key": state.config.secrets.is_some(),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelForm {
    base_url: String,
    model: String,
    /// Absent keeps the stored key, empty removes it.
    #[serde(default)]
    api_key: Option<String>,
}

/// An absolute http(s) URL with a host, at most 2000 chars, trailing slashes trimmed.
fn check_url(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches('/');
    if url.chars().count() > 2000 {
        return None;
    }
    let parsed = reqwest::Url::parse(url).ok()?;
    let usable = matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some();
    usable.then(|| url.to_string())
}

async fn save(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(form): Json<ModelForm>,
) -> ApiResult<StatusCode> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    let invalid = || ApiError::BadRequest("invalid_input");
    let base_url = check_url(&form.base_url).ok_or_else(invalid)?;
    let model = form.model.trim();
    if model.is_empty() || model.chars().count() > 200 {
        return Err(invalid());
    }
    if form
        .api_key
        .as_deref()
        .is_some_and(|key| key.chars().count() > 4000)
    {
        return Err(invalid());
    }
    if state.config.llm.is_some() {
        return Err(ApiError::Conflict("managed_by_environment"));
    }
    let key = match form.api_key.as_deref() {
        None => KeyChange::Keep,
        Some("") => KeyChange::Remove,
        Some(key) => {
            let secrets = state
                .config
                .secrets
                .as_ref()
                .ok_or(ApiError::BadRequest("secrets_key_missing"))?;
            KeyChange::Set(llm_setting::seal_key(secrets, key))
        }
    };
    let mut tx = basile_store::begin(&state.pool).await?;
    llm_setting::set(&mut tx, &base_url, model, &key).await?;
    let has_api_key = llm_setting::get(&mut tx)
        .await?
        .is_some_and(|row| row.api_key.is_some());
    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action: AuditAction::ModelSet,
            target: "llm",
            outcome: Outcome::Ok,
            details: json!({ "base_url": base_url, "model": model, "has_api_key": has_api_key }),
        },
    )
    .await?;
    basile_store::commit(tx).await?;
    if let Err(error) = reload(&state).await {
        tracing::warn!(%error, "model reload after save failed; the next periodic reload retries");
    }
    Ok(StatusCode::NO_CONTENT)
}
