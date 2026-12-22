//! Authentication: password hashing, tokens and the request extractors.

pub mod password;
pub mod tokens;
pub mod totp;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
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
        if !parts.method.is_safe() {
            state.rate_limit(
                &format!("write:{}", claims.user_id),
                state.config.limits.writes,
            )?;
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

/// The client's address as a rate-limit key.
///
/// `X-Forwarded-For` is only honored when the direct peer is the configured
/// trusted proxy; then its right-most entry (the address the proxy saw) is
/// used. Anything else is spoofable. IPv6 clients are keyed by their /64,
/// since a single client usually holds the whole prefix.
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
        let forwarded = parts
            .headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok());
        Ok(ClientIp(client_ip(
            peer,
            state.config.trusted_proxy,
            forwarded,
        )))
    }
}

/// See [`ClientIp`].
fn client_ip<'a>(
    peer: IpAddr,
    trusted_proxy: Option<IpAddr>,
    mut forwarded: impl DoubleEndedIterator<Item = &'a str>,
) -> IpAddr {
    let peer = peer.to_canonical();
    let mut client = peer;
    if trusted_proxy.map(|p| p.to_canonical()) == Some(peer) {
        // Only the entry the proxy appended counts; if it isn't an address,
        // fall back to the proxy rather than to a client-chosen entry.
        if let Some(ip) = forwarded
            .next_back()
            .and_then(|v| v.rsplit(',').next())
            .and_then(parse_forwarded)
        {
            client = ip.to_canonical();
        }
    }
    match client {
        IpAddr::V6(v6) => {
            let prefix = u128::from(v6) & !((1u128 << 64) - 1);
            IpAddr::V6(Ipv6Addr::from(prefix))
        }
        v4 => v4,
    }
}

/// An `X-Forwarded-For` entry: `ip`, `ip:port`, `[ipv6]` or `[ipv6]:port`.
fn parse_forwarded(entry: &str) -> Option<IpAddr> {
    let entry = entry.trim();
    entry
        .parse()
        .ok()
        .or_else(|| entry.parse::<SocketAddr>().ok().map(|s| s.ip()))
        .or_else(|| {
            entry
                .strip_prefix('[')
                .and_then(|e| e.strip_suffix(']'))
                .and_then(|e| e.parse().ok())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn ipv6_clients_are_keyed_by_their_prefix() {
        let a = client_ip(ip("2001:db8:1:2:aaaa::1"), None, std::iter::empty());
        let b = client_ip(ip("2001:db8:1:2:bbbb::2"), None, std::iter::empty());
        assert_eq!(a, b);
        assert_eq!(a, ip("2001:db8:1:2::"));
        assert_ne!(
            a,
            client_ip(ip("2001:db8:1:3::1"), None, std::iter::empty())
        );
        // IPv4-mapped addresses count as IPv4.
        assert_eq!(
            client_ip(ip("::ffff:203.0.113.5"), None, std::iter::empty()),
            ip("203.0.113.5")
        );
    }

    #[test]
    fn forwarded_for_is_honored_only_from_the_proxy() {
        let proxy = Some(ip("127.0.0.1"));
        let header = ["198.51.100.7, 203.0.113.5"];
        assert_eq!(
            client_ip(ip("127.0.0.1"), proxy, header.into_iter()),
            ip("203.0.113.5")
        );
        assert_eq!(
            client_ip(ip("192.0.2.1"), proxy, header.into_iter()),
            ip("192.0.2.1")
        );
        // A dual-stack listener sees the IPv4 proxy as IPv4-mapped.
        assert_eq!(
            client_ip(ip("::ffff:127.0.0.1"), proxy, header.into_iter()),
            ip("203.0.113.5")
        );
        // Several header lines: the last entry of the last line.
        assert_eq!(
            client_ip(
                ip("127.0.0.1"),
                proxy,
                ["198.51.100.7", "203.0.113.9"].into_iter()
            ),
            ip("203.0.113.9")
        );
    }

    #[test]
    fn forwarded_entries_with_ports_or_junk() {
        let proxy = Some(ip("127.0.0.1"));
        let peer = ip("127.0.0.1");
        assert_eq!(
            client_ip(peer, proxy, ["1.2.3.4, 203.0.113.5:43210"].into_iter()),
            ip("203.0.113.5")
        );
        assert_eq!(
            client_ip(peer, proxy, ["[2001:db8::1]:443"].into_iter()),
            ip("2001:db8::")
        );
        // An entry the proxy appended that isn't an address never lets an
        // earlier, client-chosen entry through.
        assert_eq!(
            client_ip(peer, proxy, ["1.2.3.4, unknown"].into_iter()),
            peer
        );
    }
}
