//! Authentication: password hashing, tokens and the request extractors.

pub mod password;
pub mod tokens;
pub mod totp;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use rookla_proto::Snowflake;

use crate::error::ApiError;
use crate::state::AppState;

/// The authenticated local user making the request.
#[derive(Debug, Clone, Copy)]
pub struct AuthUser(pub Snowflake);

/// The authenticated user together with the session the token belongs to.
#[derive(Debug, Clone, Copy)]
pub struct AuthSession {
    pub user: Snowflake,
    /// Refresh token family; `None` for tokens issued before sessions
    /// were tracked.
    pub session: Option<Snowflake>,
}

impl FromRequestParts<Arc<AppState>> for AuthSession {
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
        let claims = state
            .tokens
            .verify_access_claims(token)
            .ok_or_else(ApiError::unauthorized)?;
        // Suspended accounts and revoked sessions lose access immediately,
        // even though their tokens have not expired yet.
        if !state.guard.is_allowed(claims.user_id, claims.session_id) {
            return Err(ApiError::unauthorized());
        }
        Ok(AuthSession {
            user: claims.user_id,
            session: claims.session_id,
        })
    }
}

impl FromRequestParts<Arc<AppState>> for AuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        AuthSession::from_request_parts(parts, state)
            .await
            .map(|s| AuthUser(s.user))
    }
}

/// The client's IP address, used for rate limiting.
///
/// `X-Forwarded-For` is only honored when the direct peer is the configured
/// trusted proxy; then its right-most entry (the address the proxy saw) is
/// used. Anything else is spoofable.
#[derive(Debug, Clone, Copy)]
pub struct ClientIp(pub IpAddr);

impl FromRequestParts<Arc<AppState>> for ClientIp {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip())
            .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        if state.config.trusted_proxy == Some(peer) {
            let forwarded = parts
                .headers
                .get_all("x-forwarded-for")
                .iter()
                .filter_map(|v| v.to_str().ok())
                .flat_map(|v| v.split(','))
                .filter_map(|s| s.trim().parse::<IpAddr>().ok())
                .next_back();
            if let Some(ip) = forwarded {
                return Ok(ClientIp(ip));
            }
        }
        Ok(ClientIp(peer))
    }
}
