//! API error type.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use rookla_proto::api::ErrorBody;

/// An error returned to API clients as `{ "code": ..., "message": ... }`.
#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    /// Seconds for the `Retry-After` header (429 responses).
    pub retry_after: Option<u64>,
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            retry_after: None,
        }
    }

    pub fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }

    pub fn unauthorized() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or invalid access token",
        )
    }

    pub fn forbidden() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "missing_permissions",
            "you lack the permissions for this action",
        )
    }

    /// Used for resources that do not exist *or* that the caller may not see,
    /// so existence is not leaked.
    pub fn not_found(what: &str) -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("{what} not found"),
        )
    }

    /// For checks whose refusal means "not there" to the caller: turns a
    /// missing or forbidden resource into 404, but keeps server errors, so
    /// a database problem doesn't look like something was deleted.
    pub fn hide(self, what: &str) -> Self {
        if self.status == StatusCode::NOT_FOUND || self.status == StatusCode::FORBIDDEN {
            Self::not_found(what)
        } else {
            self
        }
    }

    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }

    pub fn rate_limited(wait: std::time::Duration) -> Self {
        let secs = wait.as_secs_f64().ceil().max(1.0) as u64;
        let mut err = Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            format!("too many requests, retry in {secs} s"),
        );
        err.retry_after = Some(secs);
        err
    }

    pub fn internal() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "internal server error",
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ErrorBody {
            code: self.code.to_owned(),
            message: self.message,
        };
        let mut response = (self.status, Json(body)).into_response();
        if let Some(secs) = self.retry_after {
            response
                .headers_mut()
                .insert(axum::http::header::RETRY_AFTER, secs.into());
        }
        response
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(err: sqlx::Error) -> Self {
        tracing::error!(error = %err, "database error");
        Self::internal()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(err: anyhow::Error) -> Self {
        tracing::error!(error = %err, "internal error");
        Self::internal()
    }
}

/// Trims `value` and checks that it is non-empty and at most `max` chars.
/// Unicode bidi embedding, override and isolate controls. They can make
/// text read differently than it is (e.g. `exe.txt` shown as `txt.exe`),
/// so names and other short texts never keep them.
pub fn is_bidi_override(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Removes bidi embedding/override/isolate controls.
pub fn strip_bidi_overrides(value: &str) -> String {
    value.chars().filter(|c| !is_bidi_override(*c)).collect()
}

pub fn validate_text(value: &str, max: usize, field: &str) -> ApiResult<String> {
    let cleaned = strip_bidi_overrides(value);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max {
        return Err(ApiError::bad_request(
            "invalid_field",
            format!("{field} must be 1-{max} characters"),
        ));
    }
    if trimmed.chars().any(|c| c.is_control() && c != '\n') {
        return Err(ApiError::bad_request(
            "invalid_field",
            format!("{field} contains control characters"),
        ));
    }
    Ok(trimmed.to_owned())
}
