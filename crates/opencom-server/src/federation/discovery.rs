//! Fetching and caching other servers' discovery documents.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, StatusCode};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::VerifyingKey;
use opencom_proto::user_id::validate_server_name;
use opencom_proto::WellKnown;
use reqwest::Method;

use super::http;
use super::policy::FederationConfig;
use crate::error::ApiError;

/// How long a discovery document is trusted without refetching.
const TTL: Duration = Duration::from_secs(10 * 60);
/// Minimum time between forced refetches (unknown key ids), so a peer
/// cannot make us hammer another server.
const MIN_REFRESH: Duration = Duration::from_secs(30);

struct Entry {
    fetched: Instant,
    doc: WellKnown,
}

#[derive(Default)]
pub struct DiscoveryCache {
    entries: Mutex<HashMap<String, Entry>>,
}

fn bad_peer(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, "federation_unreachable", message)
}

impl DiscoveryCache {
    fn cached(&self, server: &str, max_age: Duration) -> Option<WellKnown> {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries
            .get(server)
            .filter(|e| e.fetched.elapsed() < max_age)
            .map(|e| e.doc.clone())
    }

    /// Returns the discovery document of `server`, from cache if fresh.
    pub async fn get(&self, cfg: &FederationConfig, server: &str) -> Result<WellKnown, ApiError> {
        if let Some(doc) = self.cached(server, TTL) {
            return Ok(doc);
        }
        self.fetch(cfg, server).await
    }

    async fn fetch(&self, cfg: &FederationConfig, server: &str) -> Result<WellKnown, ApiError> {
        validate_server_name(server).map_err(|_| bad_peer("invalid server name"))?;
        let scheme = if cfg.insecure_http { "http" } else { "https" };
        let url = format!("{scheme}://{server}/.well-known/opencom");
        let (status, body) =
            http::send(cfg.insecure_http, Method::GET, &url, HeaderMap::new(), None).await?;
        if !status.is_success() {
            return Err(bad_peer(format!("discovery failed with HTTP {status}")));
        }
        let doc: WellKnown =
            serde_json::from_slice(&body).map_err(|_| bad_peer("invalid discovery document"))?;
        // A server can only speak for itself.
        if !doc.server_name.eq_ignore_ascii_case(server) {
            return Err(bad_peer("discovery document is for a different server"));
        }
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.insert(
            server.to_owned(),
            Entry {
                fetched: Instant::now(),
                doc: doc.clone(),
            },
        );
        Ok(doc)
    }

    /// Looks up a signing key of `server` by id. An unknown id triggers one
    /// refetch (key rotation), rate limited per server.
    pub async fn key(
        &self,
        cfg: &FederationConfig,
        server: &str,
        key_id: &str,
    ) -> Result<VerifyingKey, ApiError> {
        let doc = self.get(cfg, server).await?;
        if let Some(key) = find_key(&doc, key_id) {
            return key;
        }
        if self.cached(server, MIN_REFRESH).is_some() {
            return Err(unknown_key());
        }
        let doc = self.fetch(cfg, server).await?;
        find_key(&doc, key_id).unwrap_or_else(|| Err(unknown_key()))
    }
}

fn unknown_key() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        "unknown_key",
        "unknown signing key",
    )
}

fn find_key(doc: &WellKnown, key_id: &str) -> Option<Result<VerifyingKey, ApiError>> {
    let key = doc
        .signing_keys
        .iter()
        .find(|k| k.key_id == key_id && k.algorithm == "ed25519")?;
    Some(
        URL_SAFE_NO_PAD
            .decode(&key.public_key)
            .ok()
            .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok())
            .and_then(|b| VerifyingKey::from_bytes(&b).ok())
            .ok_or_else(|| bad_peer("invalid public key in discovery document")),
    )
}
