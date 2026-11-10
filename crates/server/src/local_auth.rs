//! Local username/password sign-in: login with throttling, one-time set-password links, and the
//! `create-admin` command.

use std::net::{IpAddr, SocketAddr};
use std::sync::LazyLock;

use alert_sleuth_domain::password::{self, PasswordError};
use alert_sleuth_store::audit::{self, AuditAction, NewAuditEvent, Outcome};
use alert_sleuth_store::{Error as StoreError, PgPool, local_accounts, sessions, users};
use argon2::{Argon2, PasswordHasher, PasswordVerifier};
use axum::Extension;
use axum::Router;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum_extra::extract::cookie::CookieJar;
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::json;

use crate::AppState;
use crate::auth::{Login, start_session};
use crate::config::Config;
use crate::error::{ApiError, ApiResult};

/// Window over which failed logins count toward a throttle.
pub const FAILURE_WINDOW: Duration = Duration::minutes(15);
const MAX_FAILURES_PER_USER: i64 = 5;
const MAX_FAILURES_PER_IP: i64 = 20;
/// Longest username the schema allows; anything longer cannot exist.
const MAX_USERNAME_CHARS: usize = 64;

/// Verified against when the account is unknown or has no password, so both cases cost one
/// argon2 verification and cannot be told apart by timing.
static DUMMY_HASH: LazyLock<String> = LazyLock::new(|| {
    hash_password("dummy password for unknown users").expect("hash the dummy password")
});

/// Hash a password with argon2id and a random salt; returns the PHC string.
pub fn hash_password(password: &str) -> Result<String, argon2::password_hash::Error> {
    Ok(Argon2::default()
        .hash_password(password.as_bytes())?
        .to_string())
}

/// Check a password against a PHC string; an unparsable hash is a mismatch.
pub fn verify_password(password: &str, hash: &str) -> bool {
    Argon2::default()
        .verify_password(password.as_bytes(), hash)
        .is_ok()
}

/// A username is 1..=64 characters of `[A-Za-z0-9._@-]`, so it is safe in a subject and a log line.
pub fn valid_username(username: &str) -> bool {
    (1..=MAX_USERNAME_CHARS).contains(&username.chars().count())
        && username
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '@' | '-'))
}

/// Routes for local sign-in and the public list of enabled sources.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/auth/sources", get(sources))
        .route("/auth/local/login", post(login))
        .route("/auth/local/set-password", post(set_password))
}

async fn sources(State(state): State<AppState>) -> Json<serde_json::Value> {
    let sources = state.config.auth_sources;
    Json(json!({ "oidc": sources.oidc, "local": sources.local }))
}

#[derive(Deserialize)]
struct LoginBody {
    username: String,
    password: String,
}

fn require_local(state: &AppState) -> ApiResult<()> {
    if state.config.auth_sources.local {
        Ok(())
    } else {
        Err(ApiError::NotFound)
    }
}

/// The caller's address: the rightmost entry of the trusted header when one is configured and
/// parses as an IP (a proxy appends the real peer last; earlier entries are client-controlled),
/// otherwise the socket peer. The result is a parsed address, so it is always short.
fn client_ip(config: &Config, headers: &HeaderMap, peer: Option<SocketAddr>) -> String {
    let from_header = config
        .client_ip_header
        .as_deref()
        .and_then(|name| headers.get_all(name).iter().next_back())
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.rsplit(',').next())
        .and_then(|last| last.trim().parse::<IpAddr>().ok());
    match (from_header, peer) {
        (Some(ip), _) => ip.to_string(),
        (None, Some(peer)) => peer.ip().to_string(),
        (None, None) => "unknown".to_string(),
    }
}

/// The username as stored in throttle keys and audit rows. The raw value is attacker-chosen and
/// the key column is bounded: an over-long name must neither overflow it (a 500 that tells
/// existing from unknown accounts) nor bloat the table. Real usernames never exceed the cap, so
/// truncation only merges buckets of names that cannot exist.
fn bounded_username(username: &str) -> String {
    username.chars().take(MAX_USERNAME_CHARS).collect()
}

async fn login(
    State(state): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    jar: CookieJar,
    Json(body): Json<LoginBody>,
) -> ApiResult<Response> {
    require_local(&state)?;
    let username = bounded_username(&body.username);
    // The name is attacker-chosen and may hold control characters: only a well-formed one is audited.
    let actor = if valid_username(&username) {
        format!("local:{username}")
    } else {
        "local:<invalid>".to_string()
    };
    let user_key = format!("user:{}", username.to_lowercase());
    let ip_key = format!(
        "ip:{}",
        client_ip(
            &state.config,
            &headers,
            peer.map(|Extension(ConnectInfo(addr))| addr)
        )
    );

    // The attempt is recorded before the password is checked (and the user key cleared on
    // success), so parallel guesses count against the limit while they are still verifying.
    // The IP row is dropped again on success, so only failed attempts spend the IP budget.
    let mut tx = alert_sleuth_store::begin(&state.pool).await?;
    let ip_attempt = local_accounts::admit_attempt(
        &mut tx,
        &user_key,
        &ip_key,
        Utc::now() - FAILURE_WINDOW,
        MAX_FAILURES_PER_USER,
        MAX_FAILURES_PER_IP,
    )
    .await?;
    alert_sleuth_store::commit(tx).await?;
    let mut conn = alert_sleuth_store::acquire(&state.pool).await?;
    let Some(ip_attempt) = ip_attempt else {
        record_denied(&mut conn, &actor, "throttled").await?;
        return Err(ApiError::TooManyAttempts);
    };

    let credential = local_accounts::credential(&mut conn, &body.username).await?;
    let (account, hash) = match credential {
        Some((user_id, Some(hash), admin)) => (Some((user_id, admin)), hash),
        _ => (None, DUMMY_HASH.clone()),
    };
    // Over-long input is refused before hashing: it would otherwise be a CPU cost lever.
    let within_bounds = password::check_length(&body.password) != Err(PasswordError::TooLong);
    let password = body.password;
    let verified = within_bounds
        && tokio::task::spawn_blocking(move || verify_password(&password, &hash))
            .await
            .map_err(|e| ApiError::Internal(e.into()))?;

    let (Some((user_id, platform_admin)), true) = (account, verified) else {
        record_denied(&mut conn, &actor, "invalid credentials").await?;
        return Err(ApiError::InvalidCredentials);
    };

    local_accounts::clear_failures(&mut conn, &user_key).await?;
    local_accounts::forget_attempt(&mut conn, ip_attempt).await?;
    let user = users::get(&mut conn, user_id)
        .await?
        .ok_or(ApiError::InvalidCredentials)?;
    drop(conn);
    let subject = user.subject.to_string();
    let email = user.email.as_ref().map(|email| email.0.clone());
    let session = start_session(
        &state,
        jar,
        Login {
            subject: &subject,
            email: email.as_deref(),
            name: &user.name.0,
            groups: &[],
            platform_admin,
            details: json!({ "method": "local" }),
        },
    )
    .await?;
    // No access looks like a bad password: a distinct status would confirm the password is valid.
    // The failure counters were already cleared above: the guess is over, and counting it would
    // only lock out the legitimate owner of a roleless account.
    let jar = session.ok_or(ApiError::InvalidCredentials)?;
    Ok((jar, StatusCode::NO_CONTENT).into_response())
}

async fn record_denied(
    conn: &mut alert_sleuth_store::PgConnection,
    actor: &str,
    reason: &str,
) -> ApiResult<()> {
    audit::record(
        conn,
        NewAuditEvent {
            actor,
            actor_name: actor,
            action: AuditAction::AuthLogin,
            target: "platform",
            outcome: Outcome::Denied,
            details: json!({ "reason": reason }),
        },
    )
    .await?;
    Ok(())
}

#[derive(Deserialize)]
struct SetPasswordBody {
    token: String,
    password: String,
}

async fn set_password(
    State(state): State<AppState>,
    Json(body): Json<SetPasswordBody>,
) -> ApiResult<StatusCode> {
    require_local(&state)?;
    // The token is validated first and locked, so an anonymous junk request costs one indexed
    // lookup and never reaches argon2.
    let mut tx = alert_sleuth_store::begin(&state.pool).await?;
    let user_id = local_accounts::lock_set_token(&mut tx, &body.token)
        .await?
        .ok_or(ApiError::BadRequest("invalid_token"))?;
    password::check_length(&body.password).map_err(|error| {
        ApiError::BadRequest(match error {
            PasswordError::TooShort => "password_too_short",
            PasswordError::TooLong => "password_too_long",
        })
    })?;
    let password = body.password;
    let hash = tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|e| ApiError::Internal(e.into()))?
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("password hashing failed: {e}")))?;
    local_accounts::consume_set_token(&mut tx, &body.token, &hash)
        .await?
        .ok_or(ApiError::BadRequest("invalid_token"))?;
    let user = users::get(&mut tx, user_id)
        .await?
        .ok_or(ApiError::BadRequest("invalid_token"))?;
    // A new password lifts the lockout that prompted the reset, and ends every session opened
    // with the old credentials.
    if let Some(username) = local_accounts::username(&mut tx, user_id).await? {
        local_accounts::clear_failures(&mut tx, &format!("user:{}", username.to_lowercase()))
            .await?;
    }
    sessions::delete_for_user(&mut tx, user_id).await?;
    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: &user.subject.to_string(),
            actor_name: &user.name.0,
            action: AuditAction::PasswordSet,
            target: "platform",
            outcome: Outcome::Ok,
            details: json!({}),
        },
    )
    .await?;
    alert_sleuth_store::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `create-admin <username>`: read a password twice from the terminal and create a platform
/// administrator with it. Prints only "created"; the password never touches argv or a log.
pub async fn create_admin(pool: &PgPool, username: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        valid_username(username),
        "username must be 1-{MAX_USERNAME_CHARS} characters of letters, digits, '.', '_', '@' or '-'"
    );
    let password = rpassword::prompt_password("Password: ")?;
    let repeat = rpassword::prompt_password("Repeat password: ")?;
    anyhow::ensure!(password == repeat, "passwords do not match");
    password::check_length(&password).map_err(|error| match error {
        PasswordError::TooShort => anyhow::anyhow!("password is too short (minimum 12 characters)"),
        PasswordError::TooLong => anyhow::anyhow!("password is too long (maximum 256 characters)"),
    })?;
    let hash = hash_password(&password).map_err(|e| anyhow::anyhow!("hashing failed: {e}"))?;

    let mut tx = alert_sleuth_store::begin(pool).await?;
    let (_, token) = match local_accounts::create(&mut tx, username, username, None, true).await {
        Ok(created) => created,
        Err(StoreError::UniqueViolation { .. }) => {
            anyhow::bail!("an account named '{username}' already exists")
        }
        Err(error) => return Err(error.into()),
    };
    // The account gets its password now, so the set-password link create() issued must not stay live.
    local_accounts::consume_set_token(&mut tx, &token, &hash)
        .await?
        .ok_or_else(|| anyhow::anyhow!("new account lost its set-password token"))?;
    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: "cli",
            actor_name: "create-admin",
            action: AuditAction::LocalAccountCreate,
            target: &format!("local:{username}"),
            outcome: Outcome::Ok,
            details: json!({ "platform_admin": true }),
        },
    )
    .await?;
    alert_sleuth_store::commit(tx).await?;
    println!("created");
    Ok(())
}
