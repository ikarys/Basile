//! API error type and response conversion.

use alert_sleuth_store::Error as StoreError;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use serde_json::json;

/// Errors returned by API handlers.
///
/// The body is always `{"error": "<code>"}` with a code from a closed set, so clients translate
/// it and nothing server-side leaks: `unauthenticated`, `forbidden`, `internal`,
/// `llm_not_configured`, `login_failed`, `invalid_login_state`, `invalid_locale`.
#[derive(Debug)]
pub enum ApiError {
    Unauthenticated,
    Forbidden,
    /// Holds one of the codes above.
    BadRequest(&'static str),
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
            Self::BadRequest(code) => {
                (StatusCode::BAD_REQUEST, Json(json!({ "error": code }))).into_response()
            }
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
