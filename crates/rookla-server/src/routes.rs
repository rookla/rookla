//! HTTP router.

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{header, Method};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use rookla_proto::{WellKnown, PROTOCOL_VERSION};
use serde_json::{json, Value};
use tower_http::cors::{Any, CorsLayer};
use tower_http::trace::TraceLayer;
use tracing::Instrument;

use crate::error::ApiError;
use crate::state::AppState;
use crate::{api, gateway};

/// Largest accepted request body. Messages are capped at 4000 characters,
/// so this leaves generous headroom while bounding memory per request.
const MAX_BODY_BYTES: usize = 64 * 1024;

/// Builds the application router.
pub fn router(state: Arc<AppState>) -> Router {
    // Authentication uses bearer tokens, never cookies, so allowing any
    // origin is safe: a foreign page cannot obtain a user's token.
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PATCH,
            Method::PUT,
            Method::DELETE,
        ])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE]);

    let api = api::router().route("/gateway", get(gateway::upgrade));

    Router::new()
        .route("/health", get(health))
        .route("/.well-known/rookla", get(well_known))
        .nest("/api/v0", api)
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn(harden))
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

/// Requests taking longer than this are aborted with 503.
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const UPLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// Runs a request to its end, also when the client goes away or the timeout
/// strikes: a change that is already in the database must still be announced.
async fn run(req: Request, next: Next) -> Response {
    if req.method().is_safe() {
        return next.run(req).await;
    }
    let work = next.run(req).instrument(tracing::Span::current());
    match tokio::spawn(work).await {
        Ok(response) => response,
        Err(err) => {
            tracing::error!(error = %err, "request handler failed");
            ApiError::internal().into_response()
        }
    }
}

/// Applies request timeouts, security headers and a uniform JSON error
/// format for errors produced by the framework itself (malformed JSON,
/// bad path parameters, unknown routes, oversized bodies, ...).
async fn harden(req: Request, next: Next) -> Response {
    // Uploads read large bodies from possibly slow connections.
    let path = req.uri().path();
    let timeout = if path.ends_with("/attachments")
        || path.ends_with("/users/@me/avatar")
        || path.ends_with("/icon")
        || path.ends_with("/decorations")
    {
        UPLOAD_TIMEOUT
    } else {
        REQUEST_TIMEOUT
    };
    // WebSocket upgrades too: they answer right away, and the connection
    // lives on in its own task.
    let mut response = match tokio::time::timeout(timeout, run(req, next)).await {
        Ok(response) => response,
        Err(_) => ApiError::new(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "timeout",
            "the request took too long",
        )
        .into_response(),
    };

    let status = response.status();
    let is_json = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    if (status.is_client_error() || status.is_server_error()) && !is_json {
        let (parts, body) = response.into_parts();
        let text = axum::body::to_bytes(body, 4096).await.unwrap_or_default();
        let message = String::from_utf8_lossy(&text).trim().to_owned();
        let code = match status.as_u16() {
            404 => "not_found",
            405 => "method_not_allowed",
            408 => "timeout",
            413 => "payload_too_large",
            415 => "unsupported_media_type",
            400 | 422 => "invalid_request",
            s if s >= 500 => "internal_error",
            _ => "bad_request",
        };
        let message = if message.is_empty() {
            status.canonical_reason().unwrap_or("error").to_lowercase()
        } else {
            message
        };
        let mut fixed = ApiError::new(status, code, message).into_response();
        // Keep headers such as Allow or Retry-After.
        for (name, value) in parts.headers.iter() {
            if name != header::CONTENT_TYPE && name != header::CONTENT_LENGTH {
                fixed.headers_mut().insert(name.clone(), value.clone());
            }
        }
        response = fixed;
    }

    let headers = response.headers_mut();
    let set = |headers: &mut axum::http::HeaderMap, name: &'static str, value: &'static str| {
        headers
            .entry(name)
            .or_insert(axum::http::HeaderValue::from_static(value));
    };
    set(headers, "x-content-type-options", "nosniff");
    set(headers, "referrer-policy", "no-referrer");
    set(headers, "x-frame-options", "DENY");
    set(
        headers,
        "content-security-policy",
        "default-src 'none'; frame-ancestors 'none'",
    );
    // API responses may contain tokens or private data.
    set(headers, "cache-control", "no-store");
    response
}

async fn health() -> Json<Value> {
    Json(json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") }))
}

async fn well_known(State(state): State<Arc<AppState>>) -> Json<WellKnown> {
    Json(WellKnown {
        server_name: state.config.server_name.clone(),
        api_base_url: format!("{}/api/v0", state.config.public_url),
        protocol_version: PROTOCOL_VERSION.to_owned(),
        signing_keys: state.key.published(),
    })
}
