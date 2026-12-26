//! Fetching and caching other servers' discovery documents.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, StatusCode};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::VerifyingKey;
use reqwest::Method;
use rookla_proto::user_id::validate_server_name;
use rookla_proto::{WellKnown, WellKnownDelegation, RETIRED_KEY_GRACE_SECS};

use super::http;
use super::policy::FederationConfig;
use crate::error::ApiError;

/// How long a discovery document is trusted without refetching.
const TTL: Duration = Duration::from_secs(10 * 60);
/// Minimum time between forced refetches (unknown key ids), so a peer
/// cannot make us hammer another server.
const MIN_REFRESH: Duration = Duration::from_secs(30);
/// A server that couldn't be reached isn't tried again for this long.
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// Most servers kept in the cache.
const MAX_ENTRIES: usize = 1024;

struct Entry {
    fetched: Instant,
    doc: WellKnown,
}

#[derive(Default)]
pub struct DiscoveryCache {
    entries: Mutex<HashMap<String, Entry>>,
    failures: Mutex<HashMap<String, Instant>>,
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

    /// Fetches the document, unless that failed a moment ago.
    async fn fetch(&self, cfg: &FederationConfig, server: &str) -> Result<WellKnown, ApiError> {
        validate_server_name(server).map_err(|_| bad_peer("invalid server name"))?;
        if self.failed_recently(server) {
            return Err(bad_peer("the other server could not be reached"));
        }
        let result = self.fetch_now(cfg, server).await;
        self.note(server, result.is_ok());
        result
    }

    fn failed_recently(&self, server: &str) -> bool {
        let failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        failures
            .get(server)
            .is_some_and(|at| at.elapsed() < RETRY_AFTER)
    }

    fn note(&self, server: &str, reached: bool) {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        if reached {
            failures.remove(server);
            return;
        }
        if failures.len() >= MAX_ENTRIES {
            failures.retain(|_, at| at.elapsed() < RETRY_AFTER);
        }
        if failures.len() < MAX_ENTRIES {
            failures.insert(server.to_owned(), Instant::now());
        }
    }

    async fn fetch_now(&self, cfg: &FederationConfig, server: &str) -> Result<WellKnown, ApiError> {
        let mut host = server.to_owned();
        let mut hops = 0;
        let doc = loop {
            let body = fetch_document(cfg, &host).await?;
            match parse_document(&body)? {
                Document::Full(doc) => break doc,
                Document::Delegation(d) => {
                    // The delegation must come from the server name itself.
                    if hops > 0 || !d.server_name.eq_ignore_ascii_case(server) {
                        return Err(bad_peer("invalid discovery delegation"));
                    }
                    validate_server_name(&d.delegate_to)
                        .map_err(|_| bad_peer("invalid discovery delegation"))?;
                    host = d.delegate_to;
                    hops += 1;
                }
            }
        };
        // A server can only speak for itself.
        if !doc.server_name.eq_ignore_ascii_case(server) {
            return Err(bad_peer("discovery document is for a different server"));
        }
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        // Server names come from unauthenticated requests: keep the cache
        // bounded by dropping stale entries, then the oldest one.
        if entries.len() >= MAX_ENTRIES && !entries.contains_key(server) {
            entries.retain(|_, e| e.fetched.elapsed() < TTL);
            if entries.len() >= MAX_ENTRIES {
                let oldest = entries
                    .iter()
                    .min_by_key(|(_, e)| e.fetched)
                    .map(|(k, _)| k.clone());
                if let Some(oldest) = oldest {
                    entries.remove(&oldest);
                }
            }
        }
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

async fn fetch_document(cfg: &FederationConfig, host: &str) -> Result<Vec<u8>, ApiError> {
    let scheme = if cfg.insecure_http { "http" } else { "https" };
    let url = format!("{scheme}://{host}/.well-known/rookla");
    let (status, body) =
        http::send(cfg.insecure_http, Method::GET, &url, HeaderMap::new(), None).await?;
    if !status.is_success() {
        return Err(bad_peer(format!("discovery failed with HTTP {status}")));
    }
    Ok(body.to_vec())
}

enum Document {
    Full(WellKnown),
    Delegation(WellKnownDelegation),
}

fn parse_document(body: &[u8]) -> Result<Document, ApiError> {
    if let Ok(doc) = serde_json::from_slice::<WellKnown>(body) {
        return Ok(Document::Full(doc));
    }
    serde_json::from_slice::<WellKnownDelegation>(body)
        .map(Document::Delegation)
        .map_err(|_| bad_peer("invalid discovery document"))
}

fn unknown_key() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        "unknown_key",
        "unknown signing key",
    )
}

/// Finds a key for verifying requests and tokens. A retired key is only
/// accepted shortly after its rotation (requests and tokens in flight).
fn find_key(doc: &WellKnown, key_id: &str) -> Option<Result<VerifyingKey, ApiError>> {
    let key = doc
        .signing_keys
        .iter()
        .find(|k| k.key_id == key_id && k.algorithm == "ed25519")?;
    if let Some(retired_at) = key.retired_at {
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        if now > retired_at.saturating_add(RETIRED_KEY_GRACE_SECS) {
            return Some(Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "unknown_key",
                "signing key has been retired",
            )));
        }
    }
    Some(
        URL_SAFE_NO_PAD
            .decode(&key.public_key)
            .ok()
            .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok())
            .and_then(|b| VerifyingKey::from_bytes(&b).ok())
            .ok_or_else(|| bad_peer("invalid public key in discovery document")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rookla_proto::PublicSigningKey;

    #[tokio::test]
    async fn an_unreachable_server_is_not_asked_again_right_away() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = listener.local_addr().unwrap().to_string();
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = asked.clone();
        tokio::spawn(async move {
            // Hangs up on everybody.
            while listener.accept().await.is_ok() {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        });
        let cfg = FederationConfig {
            insecure_http: true,
            ..Default::default()
        };
        let cache = DiscoveryCache::default();
        assert!(cache.get(&cfg, &server).await.is_err());
        let after_first = asked.load(std::sync::atomic::Ordering::SeqCst);
        assert!(after_first > 0);
        assert!(cache.get(&cfg, &server).await.is_err());
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), after_first);
    }

    #[test]
    fn retired_keys_only_verify_during_the_grace_period() {
        let key = ed25519_dalek::SigningKey::from_bytes(&[3; 32]);
        let public = URL_SAFE_NO_PAD.encode(key.verifying_key().as_bytes());
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let doc = |retired_at| WellKnown {
            server_name: "a.example".into(),
            api_base_url: String::new(),
            protocol_version: String::new(),
            signing_keys: vec![PublicSigningKey {
                key_id: "k".into(),
                algorithm: "ed25519".into(),
                public_key: public.clone(),
                retired_at,
            }],
        };
        assert!(find_key(&doc(None), "k").unwrap().is_ok());
        assert!(find_key(&doc(Some(now - 60)), "k").unwrap().is_ok());
        let late = now - RETIRED_KEY_GRACE_SECS - 60;
        assert!(find_key(&doc(Some(late)), "k").unwrap().is_err());
        assert!(find_key(&doc(None), "other").is_none());
    }
}
