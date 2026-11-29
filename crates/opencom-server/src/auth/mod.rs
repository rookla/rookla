//! Authentication: password hashing, tokens and the request extractor.

pub mod password;
pub mod tokens;

use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use opencom_proto::Snowflake;

use crate::error::ApiError;
use crate::state::AppState;

/// The authenticated local user making the request.
#[derive(Debug, Clone, Copy)]
pub struct AuthUser(pub Snowflake);

impl FromRequestParts<Arc<AppState>> for AuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let header = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(ApiError::unauthorized)?;
        let token = header
            .strip_prefix("Bearer ")
            .ok_or_else(ApiError::unauthorized)?;
        state
            .tokens
            .verify_access(token)
            .map(AuthUser)
            .ok_or_else(ApiError::unauthorized)
    }
}
