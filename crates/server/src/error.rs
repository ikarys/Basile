//! API error type and response conversion.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use basile_store::Error as StoreError;
use serde_json::json;

/// Errors returned by API handlers.
///
/// The body is always `{"error": "<code>"}` with a code from a closed set, so clients translate
/// it and nothing server-side leaks: `unauthenticated`, `forbidden`, `internal`,
/// `llm_not_configured`, `login_failed`, `invalid_login_state`, `invalid_locale`,
/// `invalid_credentials`, `too_many_attempts`, `invalid_token`, `password_too_short`,
/// `password_too_long`, `invalid_input`, `secrets_key_missing`, `already_exists`,
/// `local_auth_disabled`, `not_found`, `exceeds_ceiling`,
/// `cannot_delete_self`, `account_has_cases`, `connector_not_allowed`, `run_in_progress`,
/// `builtin`, `invalid_recipe`. Only `invalid_recipe` adds a `reason`.
#[derive(Debug)]
pub enum ApiError {
    Unauthenticated,
    Forbidden,
    /// Unknown user and wrong password share this one answer, so a login cannot probe for accounts.
    InvalidCredentials,
    TooManyAttempts,
    NotFound,
    /// The request clashes with current state; holds `already_exists`, `local_auth_disabled`,
    /// `cannot_delete_self`, `account_has_cases`, `run_in_progress`, `declared_in_file`, `case_closed` or `builtin`.
    Conflict(&'static str),
    /// Holds one of the codes above, e.g. `invalid_input`, `secrets_key_missing` or
    /// `connector_not_allowed`.
    BadRequest(&'static str),
    /// A recipe the loader refused. The reason describes the admin's own YAML back to them, so
    /// it carries no server state.
    InvalidRecipe(String),
    Internal(anyhow::Error),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            Self::Unauthenticated => (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "unauthenticated" })),
            )
                .into_response(),
            Self::Forbidden => {
                (StatusCode::FORBIDDEN, Json(json!({ "error": "forbidden" }))).into_response()
            }
            Self::InvalidCredentials => (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "invalid_credentials" })),
            )
                .into_response(),
            Self::TooManyAttempts => (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({ "error": "too_many_attempts" })),
            )
                .into_response(),
            Self::NotFound => {
                (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found" }))).into_response()
            }
            Self::Conflict(code) => {
                (StatusCode::CONFLICT, Json(json!({ "error": code }))).into_response()
            }
            Self::BadRequest(code) => {
                (StatusCode::BAD_REQUEST, Json(json!({ "error": code }))).into_response()
            }
            Self::InvalidRecipe(reason) => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_recipe", "reason": reason })),
            )
                .into_response(),
            Self::Internal(error) => {
                tracing::error!(error = %error, "internal server error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": "internal" })),
                )
                    .into_response()
            }
        }
    }
}

impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> Self {
        Self::Internal(error.into())
    }
}

/// Result type for API handlers.
pub type ApiResult<T> = Result<T, ApiError>;

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    #[tokio::test]
    async fn internal_body_hides_the_cause() {
        let response = ApiError::Internal(anyhow::anyhow!("connection refused at 10.0.0.5:5432"))
            .into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        assert_eq!(&body[..], br#"{"error":"internal"}"#);
    }
}
