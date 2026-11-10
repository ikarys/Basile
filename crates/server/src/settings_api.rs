//! Platform settings routes. Every route is `ManagePlatform` on the platform scope; values
//! are checked against the closed list in the domain before they reach the store.

use alert_sleuth_domain::policy::{Action, Scope};
use alert_sleuth_domain::settings::{DEFS, SettingDef, check, def};
use alert_sleuth_store::audit::{self, AuditAction, NewAuditEvent, Outcome};
use alert_sleuth_store::settings;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::{get, put};
use serde_json::{Value, json};

use crate::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult};

/// Settings routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/platform/settings", get(list))
        .route("/api/platform/settings/{key}", put(update))
}

/// Every setting with its effective value, default and bounds, in list order.
async fn list(State(state): State<AppState>, user: CurrentUser) -> ApiResult<Json<Vec<Value>>> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    let mut conn = alert_sleuth_store::acquire(&state.pool).await?;
    let stored = settings::rows(&mut conn).await?;
    let view = |d: &SettingDef| {
        let value = stored
            .iter()
            .find(|(k, v)| k == d.key && check(k, *v).is_some())
            .map_or(d.default, |(_, v)| *v);
        json!({ "key": d.key, "value": value, "default": d.default, "min": d.min, "max": d.max })
    };
    Ok(Json(DEFS.iter().map(view).collect()))
}

/// Set a setting to an integer within its bounds, or reset it to the default with `null`.
async fn update(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(key): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<StatusCode> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    let invalid = || ApiError::BadRequest("invalid_input");
    let def = def(&key).ok_or_else(invalid)?;
    let new = match body.get("value") {
        Some(Value::Null) => None,
        Some(value) => {
            let value = value.as_i64().ok_or_else(invalid)?;
            check(def.key, value).ok_or_else(invalid)?;
            Some(value)
        }
        None => return Err(invalid()),
    };
    let mut tx = alert_sleuth_store::begin(&state.pool).await?;
    let old = match new {
        Some(value) => settings::set(&mut tx, def.key, value, user.user_id).await?,
        None => settings::reset(&mut tx, def.key).await?,
    };
    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action: AuditAction::PlatformSettingUpdated,
            target: def.key,
            outcome: Outcome::Ok,
            details: json!({ "key": def.key, "old": old, "new": new }),
        },
    )
    .await?;
    alert_sleuth_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}
