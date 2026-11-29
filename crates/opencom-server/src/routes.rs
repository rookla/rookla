//! HTTP routes.

use std::sync::Arc;

use axum::extract::State;
use axum::http::Method;
use axum::routing::get;
use axum::{Json, Router};
use opencom_proto::{WellKnown, PROTOCOL_VERSION};
use serde_json::{json, Value};
use tower_http::cors::{Any, CorsLayer};
use tower_http::trace::TraceLayer;

use crate::config::Config;
use crate::keys::ServerKey;

/// Shared state available to all handlers.
pub struct AppState {
    pub config: Config,
    pub key: ServerKey,
}

/// Builds the application router.
pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/.well-known/opencom", get(well_known))
        // Public, unauthenticated read-only endpoints: any origin may read
        // them, but never with credentials.
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods([Method::GET]),
        )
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    fn test_state() -> Arc<AppState> {
        Arc::new(AppState {
            config: Config {
                server_name: "test.local".into(),
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                public_url: "https://test.local".into(),
                data_dir: std::env::temp_dir(),
            },
            key: ServerKey::from_signing_key(ServerKey::generate().unwrap()),
        })
    }

    #[tokio::test]
    async fn well_known_publishes_key() {
        let state = test_state();
        let expected_key = state.key.public();
        let res = router(state)
            .oneshot(
                Request::get("/.well-known/opencom")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        let body = axum::body::to_bytes(res.into_body(), 64 * 1024)
            .await
            .unwrap();
        let doc: WellKnown = serde_json::from_slice(&body).unwrap();
        assert_eq!(doc.server_name, "test.local");
        assert_eq!(doc.api_base_url, "https://test.local/api/v0");
        assert_eq!(doc.signing_keys, vec![expected_key]);
    }

    #[tokio::test]
    async fn health_ok() {
        let res = router(test_state())
            .oneshot(Request::get("/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }
}
