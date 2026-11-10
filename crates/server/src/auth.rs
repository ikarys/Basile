//! Authentication routes, session extraction, and CSRF enforcement.

use alert_sleuth_domain::policy::{self, Action, Scope};
use alert_sleuth_domain::{Access, Principal};
use alert_sleuth_store::audit::{self, AuditAction, NewAuditEvent, Outcome};
use alert_sleuth_store::{sessions, teams, users};
use axum::Router;
use axum::extract::{FromRequestParts, Query, State};
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use serde::Deserialize;
use serde_json::json;
use time::Duration as CookieDuration;

use crate::AppState;
use crate::error::{ApiError, ApiResult};
use crate::oidc::LoginState;

pub const SESSION_COOKIE: &str = "as_session";
pub const LOGIN_COOKIE: &str = "as_login";
pub const CSRF_HEADER: &str = "x-csrf-token";

/// Authenticated user with session metadata.
#[derive(Clone, Debug)]
pub struct CurrentUser {
    pub user_id: uuid::Uuid,
    pub locale: Option<String>,
    pub principal: Principal,
    pub token: String,
    pub csrf_token: String,
}

impl CurrentUser {
    /// Check whether the current user may perform an action; a denial is audited and logged.
    pub async fn require(&self, state: &AppState, action: Action, scope: Scope) -> ApiResult<()> {
        if policy::can(&self.principal, action, scope) {
            return Ok(());
        }
        tracing::warn!(target: "authz", subject = %self.principal.subject, action = action.as_str(), "access denied");
        // A failed audit write is logged, never surfaced: the answer stays a 403, not a 500 or an allow.
        if let Err(error) = self.record_denial(state, action).await {
            tracing::error!(%error, "failed to audit access denial");
        }
        Err(ApiError::Forbidden)
    }

    async fn record_denial(
        &self,
        state: &AppState,
        action: Action,
    ) -> alert_sleuth_store::Result<()> {
        let mut conn = alert_sleuth_store::acquire(&state.pool).await?;
        audit::record(
            &mut conn,
            NewAuditEvent {
                actor: &self.principal.subject,
                actor_name: &self.principal.name,
                action: AuditAction::AccessDenied,
                target: action.as_str(),
                outcome: Outcome::Denied,
                details: json!({}),
            },
        )
        .await
        .map(|_| ())
    }
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let jar = CookieJar::from_headers(&parts.headers);
        let session_cookie = jar.get(SESSION_COOKIE).ok_or(ApiError::Unauthenticated)?;
        let token = session_cookie.value().to_string();

        let mut conn = alert_sleuth_store::acquire(&state.pool).await?;
        let session = sessions::find_valid(&mut conn, &token)
            .await?
            .ok_or(ApiError::Unauthenticated)?;
        let user = users::get(&mut conn, session.user_id.0)
            .await?
            .ok_or(ApiError::Unauthenticated)?;

        // An unreadable snapshot yields no access rather than an error: fail closed.
        let access: Access = serde_json::from_value(session.access.0.clone()).unwrap_or_default();

        let principal = Principal {
            subject: user.subject.to_string(),
            name: user.name.0.clone(),
            email: user.email.as_ref().map(|email| email.0.clone()),
            access,
        };

        if !matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS) {
            let csrf = parts
                .headers
                .get(CSRF_HEADER)
                .and_then(|value| value.to_str().ok())
                .unwrap_or("");
            if !tokens_equal(csrf, &session.csrf_token.to_string()) {
                return Err(ApiError::Forbidden);
            }
        }

        Ok(Self {
            user_id: user.id.0,
            locale: user.locale.as_ref().map(|locale| locale.to_string()),
            principal,
            token,
            csrf_token: session.csrf_token.to_string(),
        })
    }
}

/// Authentication routes.
pub fn routes() -> Router<AppState> {
    let router = Router::new()
        .route("/auth/login", get(login))
        .route("/auth/callback", get(callback))
        .route("/auth/logout", post(logout));

    #[cfg(feature = "dev-auth")]
    let router = router.route("/auth/dev-login", get(dev_login));

    router
}

async fn login(State(state): State<AppState>, jar: CookieJar) -> ApiResult<Response> {
    let Some(oidc) = &state.oidc else {
        // Without an IdP, a dev build sends the sign-in button to the fixed dev user.
        #[cfg(feature = "dev-auth")]
        return Ok(Redirect::to("/auth/dev-login").into_response());
        #[cfg(not(feature = "dev-auth"))]
        return Ok(StatusCode::NOT_FOUND.into_response());
    };

    let (auth_url, login_state) = oidc.start();

    let mut cookie = Cookie::new(LOGIN_COOKIE, login_state.encode());
    cookie.set_http_only(true);
    cookie.set_same_site(SameSite::Lax);
    cookie.set_path("/auth");
    cookie.set_max_age(CookieDuration::minutes(10));
    if state.config.cookie_secure {
        cookie.set_secure(true);
    }

    let jar = jar.add(cookie);
    Ok((jar, Redirect::to(auth_url.as_str())).into_response())
}

#[derive(Deserialize)]
struct CallbackParams {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

async fn callback(
    State(state): State<AppState>,
    jar: CookieJar,
    Query(params): Query<CallbackParams>,
) -> ApiResult<Response> {
    let Some(oidc) = &state.oidc else {
        // Without an IdP, a dev build sends the sign-in button to the fixed dev user.
        #[cfg(feature = "dev-auth")]
        return Ok(Redirect::to("/auth/dev-login").into_response());
        #[cfg(not(feature = "dev-auth"))]
        return Ok(StatusCode::NOT_FOUND.into_response());
    };

    if params.error.is_some() {
        return Err(ApiError::BadRequest("login_failed"));
    }

    let (code, state_param) = match (params.code, params.state) {
        (Some(code), Some(state)) => (code, state),
        _ => return Err(ApiError::BadRequest("invalid_login_state")),
    };

    let login_cookie = jar
        .get(LOGIN_COOKIE)
        .ok_or_else(|| ApiError::BadRequest("invalid_login_state"))?;
    let login = LoginState::decode(login_cookie.value())
        .ok_or_else(|| ApiError::BadRequest("invalid_login_state"))?;

    if state_param != login.state {
        return Err(ApiError::BadRequest("invalid_login_state"));
    }

    let identity = match oidc.finish(code, &login).await {
        Ok(identity) => identity,
        Err(error) => {
            tracing::warn!(error = %error, "OIDC login failed");
            return Err(ApiError::BadRequest("login_failed"));
        }
    };

    let mut jar = jar.remove(Cookie::build((LOGIN_COOKIE, "")).path("/auth"));

    // Local accounts use the "local:" subject namespace; an IdP must not be able to claim one.
    if identity.subject.starts_with(LOCAL_SUBJECT_PREFIX) {
        record_login_denied(
            &state,
            &identity.subject,
            &identity.name,
            "reserved subject",
        )
        .await?;
        return Err(ApiError::Forbidden);
    }

    let platform_admin = identity
        .groups
        .iter()
        .any(|group| state.config.platform_admin_groups.contains(group));
    let session = start_session(
        &state,
        jar.clone(),
        Login {
            subject: &identity.subject,
            email: identity.email.as_deref(),
            name: &identity.name,
            groups: &identity.groups,
            platform_admin,
            details: json!({}),
        },
    )
    .await?;
    let Some(session_jar) = session else {
        return Err(ApiError::Forbidden);
    };
    jar = session_jar;

    Ok((jar, Redirect::to("/")).into_response())
}

async fn logout(
    user: CurrentUser,
    State(state): State<AppState>,
    jar: CookieJar,
) -> ApiResult<Response> {
    let mut tx = alert_sleuth_store::begin(&state.pool).await?;

    sessions::delete(&mut tx, &user.token).await?;
    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: &user.principal.subject,
            actor_name: &user.principal.name,
            action: AuditAction::AuthLogout,
            target: "platform",
            outcome: Outcome::Ok,
            details: json!({}),
        },
    )
    .await?;

    alert_sleuth_store::commit(tx).await?;

    let jar = jar.remove(Cookie::build((SESSION_COOKIE, "")).path("/"));
    Ok((jar, StatusCode::NO_CONTENT).into_response())
}

#[cfg(feature = "dev-auth")]
async fn dev_login(State(state): State<AppState>, jar: CookieJar) -> ApiResult<Response> {
    // A group, so a team can take the dev user in through its group mapping and the team pages
    // (Ask, History) are reachable in dev; platform admin alone grants no team.
    let groups = ["dev".to_string()];
    let session = start_session(
        &state,
        jar,
        Login {
            subject: "dev-user",
            email: Some("dev@example.invalid"),
            name: "Dev User",
            groups: &groups,
            platform_admin: true,
            details: json!({ "dev_auth": true }),
        },
    )
    .await?;
    let jar = session.ok_or(ApiError::Forbidden)?;

    Ok((jar, Redirect::to("/")).into_response())
}

/// Subject prefix reserved for local accounts.
const LOCAL_SUBJECT_PREFIX: &str = "local:";

pub(crate) struct Login<'a> {
    pub subject: &'a str,
    pub email: Option<&'a str>,
    pub name: &'a str,
    pub groups: &'a [String],
    pub platform_admin: bool,
    pub details: serde_json::Value,
}

async fn record_login_denied(
    state: &AppState,
    subject: &str,
    name: &str,
    reason: &str,
) -> ApiResult<()> {
    let mut conn = alert_sleuth_store::acquire(&state.pool).await?;
    audit::record(
        &mut conn,
        NewAuditEvent {
            actor: subject,
            actor_name: name,
            action: AuditAction::AuthLogin,
            target: "platform",
            outcome: Outcome::Denied,
            details: json!({ "reason": reason }),
        },
    )
    .await?;
    Ok(())
}

/// Resolve access and open a session; `None` means the user has no access and the denial is audited.
pub(crate) async fn start_session(
    state: &AppState,
    jar: CookieJar,
    login: Login<'_>,
) -> ApiResult<Option<CookieJar>> {
    let mut tx = alert_sleuth_store::begin(&state.pool).await?;

    let user = users::upsert_on_login(&mut tx, login.subject, login.email, login.name).await?;
    let access = teams::access_for(&mut tx, user.id.0, login.groups, login.platform_admin).await?;
    if access.is_empty() {
        audit::record(
            &mut tx,
            NewAuditEvent {
                actor: login.subject,
                actor_name: login.name,
                action: AuditAction::AuthLogin,
                target: "platform",
                outcome: Outcome::Denied,
                details: json!({ "reason": "no team or admin access" }),
            },
        )
        .await?;
        alert_sleuth_store::commit(tx).await?;
        return Ok(None);
    }

    let (token, _session) =
        sessions::create(&mut tx, user.id.0, &access, state.config.session_ttl).await?;
    audit::record(
        &mut tx,
        NewAuditEvent {
            actor: login.subject,
            actor_name: login.name,
            action: AuditAction::AuthLogin,
            target: "platform",
            outcome: Outcome::Ok,
            details: login.details,
        },
    )
    .await?;

    alert_sleuth_store::commit(tx).await?;

    let ttl_seconds = state.config.session_ttl.num_seconds().max(0);
    let max_age = CookieDuration::seconds(ttl_seconds);

    let mut cookie = Cookie::new(SESSION_COOKIE, token);
    cookie.set_http_only(true);
    cookie.set_same_site(SameSite::Lax);
    cookie.set_path("/");
    cookie.set_max_age(max_age);
    if state.config.cookie_secure {
        cookie.set_secure(true);
    }

    Ok(Some(jar.add(cookie)))
}

/// The comparison time does not depend on where the tokens differ.
fn tokens_equal(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }

    let mut acc = 0u8;
    for (x, y) in a.bytes().zip(b.bytes()) {
        acc |= x ^ y;
    }

    acc == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_equal_cases() {
        assert!(tokens_equal("abc", "abc"));
        assert!(!tokens_equal("abc", "abd"));
        assert!(!tokens_equal("abc", "abcd"));
        assert!(tokens_equal("", ""));
    }
}
