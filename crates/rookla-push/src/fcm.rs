//! Firebase Cloud Messaging HTTP v1 API with a service account.
//!
//! The gateway signs a JWT with the service account's RSA key, trades it
//! for an OAuth access token (cached until shortly before it expires) and
//! sends data messages: `{"p": <encrypted payload, base64url>}`.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use ring::rand::SystemRandom;
use ring::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use rookla_proto::push::{GatewayPushRequest, PushUrgency};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Mutex;

pub const FCM_URL: &str = "https://fcm.googleapis.com";
const SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";
const TIMEOUT: Duration = Duration::from_secs(10);

/// The parts of a Firebase service account key file the gateway needs.
#[derive(Clone, Deserialize)]
pub struct ServiceAccount {
    pub project_id: String,
    pub client_email: String,
    pub private_key: String,
    pub token_uri: String,
}

impl std::fmt::Debug for ServiceAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceAccount")
            .field("project_id", &self.project_id)
            .field("client_email", &self.client_email)
            .finish_non_exhaustive()
    }
}

impl ServiceAccount {
    pub fn load(path: &str) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
        let account: Self = serde_json::from_str(&text).context("not a service account key")?;
        account.key_pair()?;
        Ok(account)
    }

    fn key_pair(&self) -> anyhow::Result<RsaKeyPair> {
        let der: String = self
            .private_key
            .lines()
            .filter(|l| !l.starts_with("-----"))
            .collect();
        let der = STANDARD
            .decode(der.trim())
            .context("private_key is not PEM")?;
        RsaKeyPair::from_pkcs8(&der).map_err(|e| anyhow::anyhow!("invalid private_key: {e}"))
    }
}

#[derive(Debug)]
pub enum SendError {
    /// The registration token is unknown or no longer valid.
    Unregistered,
    Failed(String),
}

pub struct Fcm {
    account: ServiceAccount,
    key: RsaKeyPair,
    base_url: String,
    validate_only: bool,
    http: reqwest::Client,
    token: Mutex<Option<(String, Instant)>>,
}

impl Fcm {
    pub fn new(account: ServiceAccount, base_url: String, validate_only: bool) -> Self {
        let key = account.key_pair().expect("checked when loading");
        Self {
            account,
            key,
            base_url: base_url.trim_end_matches('/').to_owned(),
            validate_only,
            http: reqwest::Client::builder()
                .timeout(TIMEOUT)
                .build()
                .expect("HTTP client"),
            token: Mutex::new(None),
        }
    }

    fn assertion(&self) -> anyhow::Result<String> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
        let claims = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({
            "iss": self.account.client_email,
            "scope": SCOPE,
            "aud": self.account.token_uri,
            "iat": now,
            "exp": now + 3600,
        }))?);
        let input = format!("{header}.{claims}");
        let mut sig = vec![0; self.key.public().modulus_len()];
        self.key
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                input.as_bytes(),
                &mut sig,
            )
            .map_err(|_| anyhow::anyhow!("signing failed"))?;
        Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(sig)))
    }

    /// A valid OAuth access token, fetched again shortly before expiry.
    async fn access_token(&self) -> Result<String, SendError> {
        let mut cached = self.token.lock().await;
        if let Some((token, until)) = cached.as_ref() {
            if Instant::now() < *until {
                return Ok(token.clone());
            }
        }
        let assertion = self
            .assertion()
            .map_err(|e| SendError::Failed(e.to_string()))?;
        let body = format!(
            "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={assertion}"
        );
        let res = self
            .http
            .post(&self.account.token_uri)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .map_err(|e| SendError::Failed(format!("token request: {e}")))?;
        if !res.status().is_success() {
            return Err(SendError::Failed(format!(
                "token request: HTTP {}",
                res.status()
            )));
        }
        #[derive(Deserialize)]
        struct TokenResponse {
            access_token: String,
            expires_in: u64,
        }
        let token: TokenResponse = res
            .json()
            .await
            .map_err(|e| SendError::Failed(format!("token response: {e}")))?;
        let until = Instant::now() + Duration::from_secs(token.expires_in.saturating_sub(60));
        *cached = Some((token.access_token.clone(), until));
        Ok(token.access_token)
    }

    pub async fn send(&self, req: &GatewayPushRequest) -> Result<(), SendError> {
        let token = self.access_token().await?;
        let priority = match req.urgency {
            PushUrgency::High => "HIGH",
            PushUrgency::Normal => "NORMAL",
        };
        let message = json!({
            "validate_only": self.validate_only,
            "message": {
                "token": req.token,
                "data": { "p": req.payload },
                "android": { "priority": priority, "ttl": format!("{}s", req.ttl) },
            },
        });
        let url = format!(
            "{}/v1/projects/{}/messages:send",
            self.base_url, self.account.project_id
        );
        let res = self
            .http
            .post(url)
            .bearer_auth(token)
            .json(&message)
            .send()
            .await
            .map_err(|e| SendError::Failed(format!("send: {e}")))?;
        let status = res.status();
        if status.is_success() {
            return Ok(());
        }
        if status == reqwest::StatusCode::UNAUTHORIZED {
            // Revoked or expired early: fetch a new one next time.
            *self.token.lock().await = None;
        }
        let body: Value = res.json().await.unwrap_or(Value::Null);
        if is_unregistered(status.as_u16(), &body) {
            return Err(SendError::Unregistered);
        }
        Err(SendError::Failed(format!(
            "HTTP {status}: {}",
            body["error"]["status"].as_str().unwrap_or("unknown")
        )))
    }
}

/// Whether an FCM error means the token is dead: `UNREGISTERED`, or an
/// invalid argument about the registration token. Not any 404: a wrong
/// project or URL answers that too, and home servers delete the device.
fn is_unregistered(status: u16, body: &Value) -> bool {
    let error = &body["error"];
    let codes = error["details"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| d["errorCode"].as_str());
    let mut unregistered = false;
    for code in codes {
        unregistered |= code == "UNREGISTERED";
    }
    unregistered
        || (status == 400
            && error["message"]
                .as_str()
                .is_some_and(|m| m.contains("registration token")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_dead_tokens() {
        let unregistered = json!({"error": {"code": 404, "status": "NOT_FOUND",
            "details": [{"errorCode": "UNREGISTERED"}]}});
        assert!(is_unregistered(404, &unregistered));
        let invalid = json!({"error": {"code": 400, "status": "INVALID_ARGUMENT",
            "message": "The registration token is not a valid FCM registration token"}});
        assert!(is_unregistered(400, &invalid));
        let wrong_project = json!({"error": {"code": 404, "status": "NOT_FOUND",
            "message": "Requested entity was not found."}});
        assert!(!is_unregistered(404, &wrong_project));
        assert!(!is_unregistered(404, &Value::Null));
        let quota = json!({"error": {"code": 429, "status": "RESOURCE_EXHAUSTED"}});
        assert!(!is_unregistered(429, &quota));
        assert!(!is_unregistered(
            400,
            &json!({"error": {"message": "bad payload"}})
        ));
    }
}
