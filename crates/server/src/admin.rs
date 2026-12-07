//! Platform administration: teams, IdP group mappings, team members and local accounts.
//!
//! Every route needs `ManagePlatform` except the team list. Reading and writing a team's members
//! or groups is deliberately platform-only: a team admin of A has no route to B, nor to A's roster.

use std::collections::BTreeSet;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::{get, post};
use basile_domain::TeamRole;
use basile_domain::policy::{Action, Scope};
use basile_store::audit::{self, AuditAction, NewAuditEvent, Outcome};
use basile_store::{Error as StoreError, PgConnection, local_accounts, sessions, teams, users};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult};

const MAX_TEAM_NAME_CHARS: usize = 80;
const MAX_GROUP_CHARS: usize = 255;
const MAX_ENTRIES: usize = 1000;
const MAX_DISPLAY_NAME_CHARS: usize = 100;
const MAX_EMAIL_CHARS: usize = 254;

/// Admin routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/teams", get(list_teams).post(create_team))
        .route("/api/teams/{id}", axum::routing::delete(delete_team))
        .route("/api/teams/{id}/groups", get(get_groups).put(put_groups))
        .route("/api/teams/{id}/members", get(get_members).put(put_members))
        .route("/api/accounts", get(list_accounts).post(create_account))
        .route("/api/accounts/{id}/reset-link", post(reset_link))
        .route("/api/accounts/{id}", axum::routing::delete(delete_account))
}

fn invalid() -> ApiError {
    ApiError::BadRequest("invalid_input")
}

/// A trimmed, non-empty, control-free string within `max` characters.
fn clean(raw: &str, max: usize) -> ApiResult<String> {
    let value = raw.trim();
    let ok = (1..=max).contains(&value.chars().count()) && !value.chars().any(char::is_control);
    ok.then(|| value.to_string()).ok_or_else(invalid)
}

/// 2..=64 characters of `[a-z0-9._-]`; stricter than sign-in accepts, so new names stay unambiguous.
fn valid_new_username(name: &str) -> bool {
    (2..=64).contains(&name.len())
        && name.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

fn parse_role(raw: &str) -> ApiResult<TeamRole> {
    TeamRole::parse(raw).ok_or_else(invalid)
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
struct TeamSummary {
    id: Uuid,
    name: String,
    members: i64,
    groups: i64,
    sources: i64,
}

/// Platform admins see every team; everyone else only the teams in their session.
async fn list_teams(
    State(state): State<AppState>,
    user: CurrentUser,
) -> ApiResult<Json<Vec<TeamSummary>>> {
    user.require(&state, Action::ViewPortal, Scope::Platform)
        .await?;
    let access = &user.principal.access;
    let mut conn = basile_store::acquire(&state.pool).await?;
    let counts = teams::counts(&mut conn).await?;
    let views = teams::list(&mut conn)
        .await?
        .into_iter()
        .filter(|team| {
            access.platform_admin || access.memberships.iter().any(|m| m.team_id == team.id.0)
        })
        .map(|team| {
            let (members, groups, sources) = counts.get(&team.id.0).copied().unwrap_or_default();
            TeamSummary {
                id: team.id.0,
                name: team.name.to_string(),
                members,
                groups,
                sources,
            }
        })
        .collect();
    Ok(Json(views))
}

#[derive(Deserialize)]
struct NewTeam {
    name: String,
    /// Existing users to add as direct members.
    #[serde(default)]
    members: Vec<MemberEntry>,
    /// Local accounts to create and add as members.
    #[serde(default)]
    accounts: Vec<NewMemberAccount>,
    /// Sources to share with the team in read only.
    #[serde(default)]
    sources: Vec<String>,
}

#[derive(Deserialize)]
struct NewMemberAccount {
    username: String,
    name: String,
    role: String,
}

#[derive(Serialize)]
struct CreatedTeam {
    id: Uuid,
    name: String,
    /// One-time set-password links of the accounts created with the team; in this response only.
    links: Vec<AccountLink>,
}

#[derive(Serialize)]
struct AccountLink {
    username: String,
    set_password_url: String,
}

/// Create a team with its people and sources in one transaction: a half-created team would leave
/// accounts whose one-time link was never shown. All validation runs before the transaction opens.
async fn create_team(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(body): Json<NewTeam>,
) -> ApiResult<(StatusCode, Json<CreatedTeam>)> {
    require_platform(&state, &user).await?;
    let name = clean(&body.name, MAX_TEAM_NAME_CHARS)?;
    if body.members.len() + body.accounts.len() > MAX_ENTRIES || body.sources.len() > MAX_ENTRIES {
        return Err(invalid());
    }
    if !body.accounts.is_empty() {
        require_local_sign_in(&state)?;
    }
    let mut people = body
        .members
        .iter()
        .map(|entry| Ok((entry.user_id, parse_role(&entry.role)?)))
        .collect::<ApiResult<Vec<_>>>()?;
    let accounts = body
        .accounts
        .iter()
        .map(|account| {
            if !valid_new_username(&account.username) {
                return Err(invalid());
            }
            Ok((
                account.username.as_str(),
                clean(&account.name, MAX_DISPLAY_NAME_CHARS)?,
                parse_role(&account.role)?,
            ))
        })
        .collect::<ApiResult<Vec<_>>>()?;
    let sources: BTreeSet<&str> = body.sources.iter().map(String::as_str).collect();
    if !sources
        .iter()
        .all(|id| crate::tool_toggles::source_exists(&state, id))
    {
        return Err(invalid());
    }

    let mut tx = basile_store::begin(&state.pool).await?;
    let team = match teams::create(&mut tx, &name).await {
        Ok(team) => team,
        Err(StoreError::UniqueViolation { .. }) => {
            return Err(ApiError::Conflict("already_exists"));
        }
        Err(error) => return Err(error.into()),
    };
    for (user_id, _) in &people {
        users::get(&mut tx, *user_id).await?.ok_or_else(invalid)?;
    }
    let mut links = Vec::with_capacity(accounts.len());
    for (username, display_name, role) in accounts {
        let (created, token) =
            match local_accounts::create(&mut tx, username, &display_name, None, false).await {
                Ok(created) => created,
                Err(StoreError::UniqueViolation { .. }) => {
                    return Err(ApiError::Conflict("username_taken"));
                }
                Err(error) => return Err(error.into()),
            };
        // The token never reaches an audit row.
        audit_ok(
            &mut tx,
            &user,
            AuditAction::LocalAccountCreate,
            &format!("local:{username}"),
            json!({}),
        )
        .await?;
        people.push((created.id.0, role));
        links.push(AccountLink {
            username: username.to_string(),
            set_password_url: set_password_url(&state, &token),
        });
    }
    if !people.is_empty() {
        teams::set_members(&mut tx, team.id.0, &people).await?;
        audit_ok(
            &mut tx,
            &user,
            AuditAction::TeamMembersSet,
            &team.id.0.to_string(),
            json!({ "count": people.len(), "removed": 0 }),
        )
        .await?;
    }
    for source in &sources {
        crate::tool_toggles::share_read(&mut tx, &user, team.id.0, source).await?;
    }
    audit_ok(
        &mut tx,
        &user,
        AuditAction::TeamCreate,
        &team.id.0.to_string(),
        json!({ "name": name }),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok((
        StatusCode::CREATED,
        Json(CreatedTeam {
            id: team.id.0,
            name,
            links,
        }),
    ))
}

/// Deleting a team also revokes the sessions that carry it: access is frozen at login, so
/// without this a member would keep the team's access until the session expires.
async fn delete_team(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    require_platform(&state, &user).await?;
    let mut tx = basile_store::begin(&state.pool).await?;
    require_team(&mut tx, id).await?;
    sessions::delete_for_team(&mut tx, id).await?;
    teams::delete(&mut tx, id).await?;
    audit_ok(
        &mut tx,
        &user,
        AuditAction::TeamDelete,
        &id.to_string(),
        json!({}),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, Deserialize)]
struct GroupEntry {
    group: String,
    role: String,
}

async fn get_groups(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<GroupEntry>>> {
    require_platform(&state, &user).await?;
    let mut conn = basile_store::acquire(&state.pool).await?;
    require_team(&mut conn, id).await?;
    let entries = teams::groups(&mut conn, id)
        .await?
        .into_iter()
        .map(|(group, role)| GroupEntry {
            group,
            role: role.as_str().to_string(),
        })
        .collect();
    Ok(Json(entries))
}

/// Added or re-roled mappings apply at the next login of the affected users (see the role-freeze
/// ADR). Removing a group removes access, so the team's sessions are revoked, as for member removal.
async fn put_groups(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(body): Json<Vec<GroupEntry>>,
) -> ApiResult<StatusCode> {
    require_platform(&state, &user).await?;
    if body.len() > MAX_ENTRIES {
        return Err(invalid());
    }
    let groups = body
        .iter()
        .map(|entry| {
            Ok((
                clean(&entry.group, MAX_GROUP_CHARS)?,
                parse_role(&entry.role)?,
            ))
        })
        .collect::<ApiResult<Vec<_>>>()?;
    let mut tx = basile_store::begin(&state.pool).await?;
    require_team(&mut tx, id).await?;
    let before = teams::groups(&mut tx, id).await?;
    teams::set_groups(&mut tx, id, &groups).await?;
    if before
        .iter()
        .any(|(old, _)| !groups.iter().any(|(new, _)| new == old))
    {
        sessions::delete_for_team(&mut tx, id).await?;
    }
    audit_ok(
        &mut tx,
        &user,
        AuditAction::TeamGroupsSet,
        &id.to_string(),
        json!({ "count": groups.len() }),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, Deserialize)]
struct MemberEntry {
    user_id: Uuid,
    role: String,
}

async fn get_members(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<MemberEntry>>> {
    require_platform(&state, &user).await?;
    let mut conn = basile_store::acquire(&state.pool).await?;
    require_team(&mut conn, id).await?;
    let entries = teams::members(&mut conn, id)
        .await?
        .into_iter()
        .map(|(user_id, role)| MemberEntry {
            user_id,
            role: role.as_str().to_string(),
        })
        .collect();
    Ok(Json(entries))
}

/// Replace the direct members. Users who drop out lose their sessions at once: removal is a loss
/// of access, which must not linger in a frozen session. Role changes apply at next login.
async fn put_members(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(body): Json<Vec<MemberEntry>>,
) -> ApiResult<StatusCode> {
    require_platform(&state, &user).await?;
    if body.len() > MAX_ENTRIES {
        return Err(invalid());
    }
    let members = body
        .iter()
        .map(|entry| Ok((entry.user_id, parse_role(&entry.role)?)))
        .collect::<ApiResult<Vec<_>>>()?;
    let mut tx = basile_store::begin(&state.pool).await?;
    require_team(&mut tx, id).await?;
    for (user_id, _) in &members {
        users::get(&mut tx, *user_id).await?.ok_or_else(invalid)?;
    }
    let removed: Vec<Uuid> = teams::members(&mut tx, id)
        .await?
        .into_iter()
        .map(|(user_id, _)| user_id)
        .filter(|user_id| !members.iter().any(|(kept, _)| kept == user_id))
        .collect();
    teams::set_members(&mut tx, id, &members).await?;
    for user_id in &removed {
        sessions::delete_for_user(&mut tx, *user_id).await?;
    }
    audit_ok(
        &mut tx,
        &user,
        AuditAction::TeamMembersSet,
        &id.to_string(),
        json!({ "count": members.len(), "removed": removed.len() }),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct AccountView {
    id: Uuid,
    username: String,
    name: String,
    email: Option<String>,
    platform_admin: bool,
    has_password: bool,
}

async fn list_accounts(
    State(state): State<AppState>,
    user: CurrentUser,
) -> ApiResult<Json<Vec<AccountView>>> {
    require_platform(&state, &user).await?;
    let mut conn = basile_store::acquire(&state.pool).await?;
    let views = local_accounts::list(&mut conn)
        .await?
        .into_iter()
        .map(|account| AccountView {
            id: account.user_id,
            username: account.username,
            name: account.name,
            email: account.email,
            platform_admin: account.platform_admin,
            has_password: account.has_password,
        })
        .collect();
    Ok(Json(views))
}

#[derive(Deserialize)]
struct NewAccount {
    username: String,
    name: String,
    email: Option<String>,
}

#[derive(Serialize)]
struct CreatedAccount {
    id: Uuid,
    set_password_url: String,
}

/// The link carries the token in the fragment, which browsers never send to a server or proxy.
fn set_password_url(state: &AppState, token: &str) -> String {
    format!("{}/set-password#token={token}", state.config.public_url)
}

/// A link issued while local sign-in is off would be dead on arrival: the set-password route is absent.
fn require_local_sign_in(state: &AppState) -> ApiResult<()> {
    if state.config.auth_sources.local {
        Ok(())
    } else {
        Err(ApiError::Conflict("local_auth_disabled"))
    }
}

/// Create a local account without a password; the one-time link is in this response only.
async fn create_account(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(body): Json<NewAccount>,
) -> ApiResult<(StatusCode, Json<CreatedAccount>)> {
    require_platform(&state, &user).await?;
    require_local_sign_in(&state)?;
    if !valid_new_username(&body.username) {
        return Err(invalid());
    }
    let name = clean(&body.name, MAX_DISPLAY_NAME_CHARS)?;
    let email = body
        .email
        .as_deref()
        .map(|email| clean(email, MAX_EMAIL_CHARS))
        .transpose()?;
    let mut tx = basile_store::begin(&state.pool).await?;
    let (created, token) =
        match local_accounts::create(&mut tx, &body.username, &name, email.as_deref(), false).await
        {
            Ok(created) => created,
            Err(StoreError::UniqueViolation { .. }) => {
                return Err(ApiError::Conflict("already_exists"));
            }
            Err(error) => return Err(error.into()),
        };
    audit_ok(
        &mut tx,
        &user,
        AuditAction::LocalAccountCreate,
        &format!("local:{}", body.username),
        json!({}),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok((
        StatusCode::CREATED,
        Json(CreatedAccount {
            id: created.id.0,
            set_password_url: set_password_url(&state, &token),
        }),
    ))
}

#[derive(Serialize)]
struct ResetLink {
    set_password_url: String,
}

/// Issue a new set-password link. The password is cleared and the sessions are revoked in the
/// same transaction, so whoever held the account before the reset (possibly an attacker) is
/// signed out and cannot sign back in.
async fn reset_link(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<ResetLink>> {
    require_platform(&state, &user).await?;
    require_local_sign_in(&state)?;
    let mut tx = basile_store::begin(&state.pool).await?;
    let username = local_accounts::username(&mut tx, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let token = local_accounts::reset_link(&mut tx, id).await?;
    sessions::delete_for_user(&mut tx, id).await?;
    // The audit row says a link was issued and for whom; the token is never recorded.
    audit_ok(
        &mut tx,
        &user,
        AuditAction::AccountResetLink,
        &format!("local:{username}"),
        json!({}),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(Json(ResetLink {
        set_password_url: set_password_url(&state, &token),
    }))
}

/// Delete a local account; for a pending one this is how an invitation is cancelled. Allowed
/// with local sign-in off so cleanup always works. Deleting yourself is refused to avoid
/// locking the platform out. An account that opened cases stays, for the investigation history.
async fn delete_account(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    require_platform(&state, &user).await?;
    if user.user_id == id {
        return Err(ApiError::Conflict("cannot_delete_self"));
    }
    let mut tx = basile_store::begin(&state.pool).await?;
    let username = local_accounts::username(&mut tx, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    match local_accounts::delete(&mut tx, id).await? {
        local_accounts::DeleteOutcome::Deleted => {}
        local_accounts::DeleteOutcome::NotFound => return Err(ApiError::NotFound),
        local_accounts::DeleteOutcome::HasCases => {
            return Err(ApiError::Conflict("account_has_cases"));
        }
    }
    audit_ok(
        &mut tx,
        &user,
        AuditAction::AccountDelete,
        &format!("local:{username}"),
        json!({}),
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}
