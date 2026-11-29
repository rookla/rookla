//! HTTP router.

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, Method};
use axum::routing::get;
use axum::{Json, Router};
use opencom_proto::{WellKnown, PROTOCOL_VERSION};
use serde_json::{json, Value};
use tower_http::cors::{Any, CorsLayer};
use tower_http::trace::TraceLayer;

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
        .route("/.well-known/opencom", get(well_known))
        .nest("/api/v0", api)
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn health() -> Json<Value> {
    Json(json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") }))
}

async fn well_known(State(state): State<Arc<AppState>>) -> Json<WellKnown> {
    Json(WellKnown {
        server_name: state.config.server_name.clone(),
        api_base_url: format!("{}/api/v0", state.config.public_url),
        protocol_version: PROTOCOL_VERSION.to_owned(),
        signing_keys: vec![state.key.public()],
    })
}
