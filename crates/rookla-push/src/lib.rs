//! Rookla push gateway.
//!
//! Rookla servers that enabled it (`ROOKLA_PUSH_GATEWAY`) post encrypted
//! notifications here (`POST /v1/push`, see `rookla_proto::push`); the
//! gateway forwards them to Firebase Cloud Messaging as data messages for
//! the Rookla Android app. Payloads are end-to-end encrypted for the device
//! (RFC 8291), so neither this gateway nor Google can read them. Nothing is
//! stored; tokens are never logged.
//!
//! Callers are not authenticated (like Matrix' Sygnal): a registration
//! token is a secret only the device and its home server know. Rate limits
//! per token and per client address keep abuse in check.

pub mod fcm;
pub mod limit;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use axum::extract::{ConnectInfo, DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rookla_proto::push::{GatewayPushRequest, GATEWAY_PAYLOAD_MAX, GATEWAY_UNREGISTERED};
use serde_json::json;

use crate::fcm::{Fcm, SendError};
use crate::limit::Limiter;

/// Gateway configuration (environment variables in [`Config::from_env`]).
#[derive(Debug, Clone)]
pub struct Config {
    pub bind: SocketAddr,
    /// Firebase service account; `None` = pushes are refused with 503
    /// (lets the gateway run before Firebase is set up).
    pub fcm: Option<fcm::ServiceAccount>,
    /// Ask FCM to validate messages without delivering them.
    pub validate_only: bool,
    /// FCM API base URL (overridable for tests).
    pub fcm_url: String,
    /// Reverse proxy whose `X-Forwarded-For` header is trusted.
    pub trusted_proxy: Option<IpAddr>,
    /// Pushes per registration token and minute.
    pub per_token_per_minute: u32,
    /// Pushes per client address and minute.
    pub per_ip_per_minute: u32,
}

impl Config {
    /// | Variable | Default |
    /// |---|---|
    /// | `ROOKLA_PUSH_BIND` | `127.0.0.1:8090` |
    /// | `ROOKLA_PUSH_FCM_CREDENTIALS` | none (path to the Firebase service account JSON) |
    /// | `ROOKLA_PUSH_FCM_VALIDATE_ONLY` | `off` (`on`: FCM checks but doesn't deliver) |
    /// | `ROOKLA_PUSH_TRUSTED_PROXY` | none (IP of a reverse proxy) |
    /// | `ROOKLA_PUSH_PER_TOKEN` | `60` pushes per token and minute |
    /// | `ROOKLA_PUSH_PER_IP` | `6000` pushes per address and minute |
    pub fn from_env() -> anyhow::Result<Self> {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let bind = var("ROOKLA_PUSH_BIND")
            .unwrap_or_else(|| "127.0.0.1:8090".into())
            .parse()
            .context("invalid ROOKLA_PUSH_BIND")?;
        let fcm = match var("ROOKLA_PUSH_FCM_CREDENTIALS") {
            Some(path) => Some(
                fcm::ServiceAccount::load(path.trim())
                    .context("invalid ROOKLA_PUSH_FCM_CREDENTIALS")?,
            ),
            None => None,
        };
        let validate_only = match var("ROOKLA_PUSH_FCM_VALIDATE_ONLY").as_deref() {
            None | Some("off") => false,
            Some("on") => true,
            Some(other) => {
                anyhow::bail!("ROOKLA_PUSH_FCM_VALIDATE_ONLY must be on or off, got {other:?}")
            }
        };
        let trusted_proxy = match var("ROOKLA_PUSH_TRUSTED_PROXY") {
            Some(v) => Some(
                v.trim()
                    .parse()
                    .context("invalid ROOKLA_PUSH_TRUSTED_PROXY")?,
            ),
            None => None,
        };
        let number = |k: &str, default: u32| -> anyhow::Result<u32> {
            match var(k) {
                Some(v) => v
                    .trim()
                    .parse()
                    .ok()
                    .filter(|n| *n > 0)
                    .with_context(|| format!("{k} must be a positive number")),
                None => Ok(default),
            }
        };
        Ok(Self {
            bind,
            fcm,
            validate_only,
            fcm_url: fcm::FCM_URL.into(),
            trusted_proxy,
            per_token_per_minute: number("ROOKLA_PUSH_PER_TOKEN", 60)?,
            per_ip_per_minute: number("ROOKLA_PUSH_PER_IP", 6000)?,
        })
    }
}

pub struct AppState {
    config: Config,
    fcm: Option<Fcm>,
    tokens: Limiter,
    ips: Limiter,
}

/// Builds the gateway's router.
pub fn app(config: Config) -> Router {
    let fcm = config
        .fcm
        .clone()
        .map(|account| Fcm::new(account, config.fcm_url.clone(), config.validate_only));
    let minute = Duration::from_secs(60);
    let state = Arc::new(AppState {
        tokens: Limiter::new(config.per_token_per_minute, minute),
        ips: Limiter::new(config.per_ip_per_minute, minute),
        fcm,
        config,
    });
    let cleanup = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(300));
        loop {
            tick.tick().await;
            cleanup.tokens.forget_idle();
            cleanup.ips.forget_idle();
        }
    });
    Router::new()
        .route("/v1/push", post(push))
        .route("/health", get(health))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .with_state(state)
}

fn error(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({ "code": code, "message": message }))).into_response()
}

/// The caller's address, from `X-Forwarded-For` only behind the trusted
/// proxy (its last entry is the address the proxy saw).
fn client_ip(peer: IpAddr, trusted: Option<IpAddr>, headers: &HeaderMap) -> IpAddr {
    if Some(peer) != trusted {
        return peer;
    }
    headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|s| s.trim().parse::<IpAddr>().ok())
        .next_back()
        .unwrap_or(peer)
}

/// What the per-address limit counts by: an IPv6 client usually holds a
/// whole /64.
fn limit_key(ip: IpAddr) -> String {
    match ip.to_canonical() {
        IpAddr::V6(v6) => {
            let [a, b, c, d, ..] = v6.segments();
            format!("{a:x}:{b:x}:{c:x}:{d:x}::/64")
        }
        v4 => v4.to_string(),
    }
}

async fn health(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(json!({ "status": "ok", "fcm": state.fcm.is_some() }))
}

async fn push(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<GatewayPushRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ip = client_ip(peer.ip(), state.config.trusted_proxy, &headers);
    if !state.ips.check(&limit_key(ip)) {
        return error(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "too many pushes",
        );
    }
    let Ok(Json(req)) = body else {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_body",
            "invalid push request",
        );
    };
    let payload_ok = URL_SAFE_NO_PAD
        .decode(&req.payload)
        .is_ok_and(|p| !p.is_empty() && p.len() <= GATEWAY_PAYLOAD_MAX);
    if req.token.is_empty() || req.token.len() > 4096 || !payload_ok {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_body",
            "invalid push request",
        );
    }
    if !state.tokens.check(&req.token) {
        return error(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "too many pushes",
        );
    }
    let Some(fcm) = &state.fcm else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "fcm_unconfigured",
            "this gateway has no FCM credentials",
        );
    };
    match fcm.send(&req).await {
        Ok(()) => Json(json!({})).into_response(),
        Err(SendError::Unregistered) => error(
            StatusCode::GONE,
            GATEWAY_UNREGISTERED,
            "the token is no longer valid",
        ),
        Err(SendError::Failed(reason)) => {
            tracing::warn!(%reason, "FCM push failed");
            error(
                StatusCode::BAD_GATEWAY,
                "fcm_failed",
                "FCM did not accept the push",
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarded_for_only_from_the_proxy() {
        let proxy: IpAddr = "10.0.0.2".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "1.1.1.1, 203.0.113.9".parse().unwrap());
        assert_eq!(
            client_ip(proxy, Some(proxy), &headers),
            "203.0.113.9".parse::<IpAddr>().unwrap()
        );
        let other: IpAddr = "10.0.0.3".parse().unwrap();
        assert_eq!(client_ip(other, Some(proxy), &headers), other);
        assert_eq!(client_ip(proxy, None, &headers), proxy);
    }

    #[test]
    fn ipv6_is_limited_per_prefix() {
        let key = |s: &str| limit_key(s.parse().unwrap());
        assert_eq!(key("2001:db8:1:2::1"), key("2001:db8:1:2:ffff::9"));
        assert_ne!(key("2001:db8:1:2::1"), key("2001:db8:1:3::1"));
        assert_eq!(key("::ffff:192.0.2.1"), "192.0.2.1");
    }
}
