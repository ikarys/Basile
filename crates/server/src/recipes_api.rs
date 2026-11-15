//! Limier recipe routes. Every route is `ManagePlatform` on the platform scope, and every
//! submitted recipe goes through the same loader as the built-ins, so the admin page can store
//! nothing a run would refuse. Built-ins can be edited, reset or disabled but not deleted.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::{get, put};
use basile_domain::policy::{Action, Scope};
use basile_precinct::recipe::{self, Kind, Recipe};
use basile_store::audit::{self, AuditAction, NewAuditEvent, Outcome};
use basile_store::recipes::{self, StoredRecipe};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult};

/// Recipe routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/recipes", get(list).post(create))
        .route("/api/recipes/{id}", put(update).delete(remove))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecipeForm {
    yaml: String,
    #[serde(default = "yes")]
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecipeEdit {
    /// `None` puts a built-in back on its embedded text.
    #[serde(default)]
    yaml: Option<String>,
    enabled: bool,
}

fn yes() -> bool {
    true
}

fn parse(yaml: &str) -> ApiResult<Recipe> {
    Recipe::parse(yaml).map_err(ApiError::InvalidRecipe)
}

fn kind(recipe: &Recipe) -> &'static str {
    match recipe.kind {
        Kind::Metrics => "metrics",
        Kind::Logs => "logs",
    }
}

/// One row of the list. `kind` is null for a stored recipe the loader no longer accepts.
fn view(id: &str, builtin: bool, row: Option<&StoredRecipe>) -> Value {
    let stored = row.and_then(|row| row.yaml.as_deref());
    let yaml = stored
        .or_else(|| recipe::builtin_yaml(id))
        .unwrap_or_default();
    json!({
        "id": id,
        "builtin": builtin,
        "edited": builtin && stored.is_some(),
        "enabled": row.is_none_or(|row| row.enabled),
        "kind": Recipe::parse(yaml).ok().as_ref().map(kind),
        "yaml": yaml,
    })
}

async fn list(State(state): State<AppState>, user: CurrentUser) -> ApiResult<Json<Value>> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    let mut conn = basile_store::acquire(&state.pool).await?;
    let rows = recipes::list(&mut conn).await?;
    let builtins = recipe::builtins();
    let mut views: Vec<Value> = builtins
        .iter()
        .map(|b| view(&b.id, true, rows.iter().find(|row| row.id == b.id)))
        .collect();
    views.extend(
        rows.iter()
            .filter(|row| !builtins.iter().any(|b| b.id == row.id))
            .map(|row| view(&row.id, false, Some(row))),
    );
    views.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    Ok(Json(Value::Array(views)))
}

async fn create(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(form): Json<RecipeForm>,
) -> ApiResult<StatusCode> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    let parsed = parse(&form.yaml)?;
    if recipe::builtin_yaml(&parsed.id).is_some() {
        return Err(ApiError::Conflict("already_exists"));
    }
    let mut tx = basile_store::begin(&state.pool).await?;
    if !recipes::insert(
        &mut tx,
        &parsed.id,
        Some(&form.yaml),
        form.enabled,
        user.user_id,
    )
    .await?
    {
        return Err(ApiError::Conflict("already_exists"));
    }
    record(
        &mut tx,
        &user,
        AuditAction::RecipeCreated,
        &parsed.id,
        json!({
            "enabled": form.enabled,
            "yaml_chars": form.yaml.chars().count(),
        }),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(StatusCode::CREATED)
}

async fn update(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<String>,
    Json(form): Json<RecipeEdit>,
) -> ApiResult<StatusCode> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    if let Some(yaml) = &form.yaml
        && parse(yaml)?.id != id
    {
        return Err(ApiError::InvalidRecipe(format!("id must stay `{id}`")));
    }
    let builtin = recipe::builtin_yaml(&id).is_some();
    let mut tx = basile_store::begin(&state.pool).await?;
    match (&form.yaml, builtin) {
        (yaml, true) => {
            recipes::save(&mut tx, &id, yaml.as_deref(), form.enabled, user.user_id).await?;
        }
        (Some(yaml), false) => {
            if !recipes::update(&mut tx, &id, yaml, form.enabled, user.user_id).await? {
                return Err(ApiError::NotFound);
            }
        }
        (None, false) => return Err(ApiError::BadRequest("invalid_input")),
    }
    record(
        &mut tx,
        &user,
        AuditAction::RecipeUpdated,
        &id,
        json!({
            "enabled": form.enabled,
            "yaml_chars": form.yaml.as_ref().map(|yaml| yaml.chars().count()),
        }),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    user.require(&state, Action::ManagePlatform, Scope::Platform)
        .await?;
    if recipe::builtin_yaml(&id).is_some() {
        return Err(ApiError::Conflict("builtin"));
    }
    let mut tx = basile_store::begin(&state.pool).await?;
    if !recipes::delete(&mut tx, &id).await? {
        return Err(ApiError::NotFound);
    }
    record(&mut tx, &user, AuditAction::RecipeDeleted, &id, json!({})).await?;
    basile_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn record(
    conn: &mut basile_store::PgConnection,
    user: &CurrentUser,
    action: AuditAction,
    id: &str,
    details: Value,
) -> ApiResult<()> {
    audit::record(
        conn,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action,
            target: id,
            outcome: Outcome::Ok,
            details,
        },
    )
    .await?;
    Ok(())
}
