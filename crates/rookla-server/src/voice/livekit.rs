//! Minimal LiveKit integration: HS256 access tokens, webhook verification
//! and the few RoomService (Twirp) calls the server needs.
//!
//! LiveKit authenticates everything with JWTs signed by a shared API
//! secret, so this only needs HMAC-SHA256, not a JWT library.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// Lifetime of join tokens. LiveKit only checks it when connecting and
/// refreshes tokens of connected participants itself.
pub const JOIN_TOKEN_TTL: Duration = Duration::from_secs(120);
/// Lifetime of tokens the server uses for its own API calls.
const ADMIN_TOKEN_TTL: Duration = Duration::from_secs(60);
/// Accepted clock difference when checking webhook tokens.
const LEEWAY_SECS: u64 = 60;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Connection settings for the server's LiveKit deployment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceConfig {
    /// URL clients connect to (`ws://` or `wss://`).
    pub url: String,
    /// URL of the LiveKit HTTP API as reachable from this server.
    pub api_url: String,
    pub api_key: String,
    pub api_secret: String,
}

/// Media a participant may publish (LiveKit track sources).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PublishRights {
    pub microphone: bool,
    pub camera: bool,
    /// Screen share video; its audio also needs `microphone`, so a member
    /// who may not be heard can't be heard through a screen share either.
    pub screen: bool,
}

impl PublishRights {
    /// Everything: DM calls and the tests.
    pub const ALL: Self = Self {
        microphone: true,
        camera: true,
        screen: true,
    };

    fn sources(self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.microphone {
            out.push("MICROPHONE");
        }
        if self.camera {
            out.push("CAMERA");
        }
        if self.screen {
            out.push("SCREEN_SHARE");
            if self.microphone {
                out.push("SCREEN_SHARE_AUDIO");
            }
        }
        out
    }

    /// Source names as join tokens spell them.
    fn token_sources(self) -> Vec<String> {
        self.sources().into_iter().map(str::to_lowercase).collect()
    }

    /// Source names as the RoomService API spells them.
    fn api_sources(self) -> Vec<&'static str> {
        self.sources()
    }

    /// LiveKit treats an empty source list as "everything", so publishing
    /// must be switched off explicitly when nothing is allowed.
    fn can_publish(self) -> bool {
        self.microphone || self.camera || self.screen
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn mac(secret: &str) -> Hmac<Sha256> {
    Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length")
}

/// Signs `claims` as an HS256 JWT.
pub fn sign(secret: &str, claims: &Value) -> String {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
    let signing_input = format!("{header}.{payload}");
    let mut m = mac(secret);
    m.update(signing_input.as_bytes());
    let signature = URL_SAFE_NO_PAD.encode(m.finalize().into_bytes());
    format!("{signing_input}.{signature}")
}

/// Verifies an HS256 JWT and its `exp`/`nbf` claims; returns the claims.
pub fn verify(secret: &str, token: &str) -> Option<Value> {
    let mut parts = token.split('.');
    let (header_b64, payload, signature) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let header: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header_b64).ok()?).ok()?;
    if header.get("alg")?.as_str()? != "HS256" {
        return None;
    }
    let mut m = mac(secret);
    m.update(format!("{header_b64}.{payload}").as_bytes());
    m.verify_slice(&URL_SAFE_NO_PAD.decode(signature).ok()?)
        .ok()?;
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
    let now = now_secs();
    if claims.get("exp")?.as_u64()? + LEEWAY_SECS < now {
        return None;
    }
    if let Some(nbf) = claims.get("nbf").and_then(Value::as_u64) {
        if nbf > now + LEEWAY_SECS {
            return None;
        }
    }
    Some(claims)
}

/// What a join token grants.
pub struct JoinGrant<'a> {
    pub room: &'a str,
    pub identity: &'a str,
    pub name: &'a str,
    /// Opaque participant metadata (JSON) other clients can read.
    pub metadata: &'a str,
    pub rights: PublishRights,
}

impl VoiceConfig {
    /// A token that lets one user join one room.
    pub fn join_token(&self, grant: &JoinGrant<'_>) -> String {
        let now = now_secs();
        sign(
            &self.api_secret,
            &json!({
                "iss": self.api_key,
                "sub": grant.identity,
                "jti": grant.identity,
                "nbf": now.saturating_sub(10),
                "exp": now + JOIN_TOKEN_TTL.as_secs(),
                "name": grant.name,
                "metadata": grant.metadata,
                "video": {
                    "room": grant.room,
                    "roomJoin": true,
                    "canSubscribe": true,
                    "canPublish": grant.rights.can_publish(),
                    // Nobody sends data, so nobody may.
                    "canPublishData": false,
                    "canPublishSources": grant.rights.token_sources(),
                    "canUpdateOwnMetadata": false,
                },
            }),
        )
    }

    fn admin_token(&self, room: Option<&str>) -> String {
        let now = now_secs();
        let mut video = json!({ "roomAdmin": true, "roomList": true, "roomCreate": true });
        if let Some(room) = room {
            video["room"] = json!(room);
        }
        sign(
            &self.api_secret,
            &json!({
                "iss": self.api_key,
                "nbf": now.saturating_sub(10),
                "exp": now + ADMIN_TOKEN_TTL.as_secs(),
                "video": video,
            }),
        )
    }

    /// Checks the `Authorization` header of a webhook request against the
    /// body and returns the parsed event.
    pub fn verify_webhook(&self, authorization: &str, body: &[u8]) -> Option<WebhookEvent> {
        let token = authorization
            .strip_prefix("Bearer ")
            .unwrap_or(authorization)
            .trim();
        let claims = verify(&self.api_secret, token)?;
        if claims.get("iss")?.as_str()? != self.api_key {
            return None;
        }
        let expected = STANDARD.encode(Sha256::digest(body));
        if claims.get("sha256")?.as_str()? != expected {
            return None;
        }
        serde_json::from_slice(body).ok()
    }
}

// --------------------------------------------------------------- webhooks

#[derive(Debug, Clone, Deserialize)]
pub struct WebhookEvent {
    pub event: String,
    #[serde(default)]
    pub room: Option<WebhookRoom>,
    #[serde(default)]
    pub participant: Option<ParticipantInfo>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WebhookRoom {
    pub name: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ParticipantInfo {
    #[serde(default)]
    pub sid: String,
    #[serde(default)]
    pub identity: String,
}

// ------------------------------------------------------------ RoomService

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("livekit request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("livekit returned {0}")]
    Status(reqwest::StatusCode),
    #[error("livekit sent an answer that can't be read: {0}")]
    Answer(#[from] serde_json::Error),
}

/// Client for the LiveKit RoomService API.
#[derive(Clone)]
pub struct RoomService {
    config: VoiceConfig,
    http: reqwest::Client,
}

#[derive(Deserialize)]
struct RoomList {
    #[serde(default)]
    rooms: Vec<WebhookRoom>,
}

#[derive(Deserialize)]
struct ParticipantList {
    #[serde(default)]
    participants: Vec<ParticipantInfo>,
}

impl RoomService {
    pub fn new(config: VoiceConfig) -> Self {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .unwrap_or_default();
        Self { config, http }
    }

    pub fn config(&self) -> &VoiceConfig {
        &self.config
    }

    /// Calls a RoomService method. A `not_found` answer (room or
    /// participant already gone) is returned as `Ok(None)`.
    async fn call(
        &self,
        method: &str,
        room: Option<&str>,
        body: Value,
    ) -> Result<Option<Value>, ApiError> {
        let url = format!(
            "{}/twirp/livekit.RoomService/{method}",
            self.config.api_url.trim_end_matches('/')
        );
        let response = self
            .http
            .post(url)
            .bearer_auth(self.config.admin_token(room))
            .json(&body)
            .send()
            .await?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            // A wrong address or a proxy answers 404 too.
            let gone = response
                .json::<Value>()
                .await
                .is_ok_and(|body| body["code"] == "not_found");
            return if gone {
                Ok(None)
            } else {
                Err(ApiError::Status(status))
            };
        }
        if !status.is_success() {
            return Err(ApiError::Status(status));
        }
        Ok(Some(response.json().await?))
    }

    pub async fn list_rooms(&self) -> Result<Vec<String>, ApiError> {
        let Some(value) = self.call("ListRooms", None, json!({})).await? else {
            return Ok(Vec::new());
        };
        let list: RoomList = serde_json::from_value(value)?;
        Ok(list.rooms.into_iter().map(|r| r.name).collect())
    }

    pub async fn list_participants(&self, room: &str) -> Result<Vec<ParticipantInfo>, ApiError> {
        let Some(value) = self
            .call("ListParticipants", Some(room), json!({ "room": room }))
            .await?
        else {
            return Ok(Vec::new());
        };
        let list: ParticipantList = serde_json::from_value(value)?;
        Ok(list.participants)
    }

    pub async fn remove_participant(&self, room: &str, identity: &str) -> Result<(), ApiError> {
        self.call(
            "RemoveParticipant",
            Some(room),
            json!({ "room": room, "identity": identity }),
        )
        .await
        .map(|_| ())
    }

    pub async fn update_rights(
        &self,
        room: &str,
        identity: &str,
        rights: PublishRights,
    ) -> Result<(), ApiError> {
        self.call(
            "UpdateParticipant",
            Some(room),
            json!({
                "room": room,
                "identity": identity,
                "permission": {
                    "canSubscribe": true,
                    "canPublish": rights.can_publish(),
                    // Nobody sends data, so nobody may.
                    "canPublishData": false,
                    "canPublishSources": rights.api_sources(),
                },
            }),
        )
        .await
        .map(|_| ())
    }

    pub async fn delete_room(&self, room: &str) -> Result<(), ApiError> {
        self.call("DeleteRoom", Some(room), json!({ "room": room }))
            .await
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> VoiceConfig {
        VoiceConfig {
            url: "ws://127.0.0.1:7880".into(),
            api_url: "http://127.0.0.1:7880".into(),
            api_key: "devkey".into(),
            api_secret: "a-test-secret-that-is-long-enough-for-livekit".into(),
        }
    }

    #[test]
    fn sign_and_verify_roundtrip() {
        let token = sign("s", &json!({ "exp": now_secs() + 60, "x": 1 }));
        assert_eq!(verify("s", &token).unwrap()["x"], 1);
        assert!(verify("other", &token).is_none());
        let expired = sign("s", &json!({ "exp": now_secs() - 3600 }));
        assert!(verify("s", &expired).is_none());
    }

    #[test]
    fn rejects_other_algorithms() {
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none"}"#);
        let payload = URL_SAFE_NO_PAD.encode(br#"{"exp":99999999999}"#);
        assert!(verify("s", &format!("{header}.{payload}.")).is_none());
    }

    #[test]
    fn join_token_grants() {
        let c = config();
        let token = c.join_token(&JoinGrant {
            room: "42",
            identity: "7",
            name: "Alice",
            metadata: "{}",
            rights: PublishRights {
                microphone: true,
                camera: false,
                screen: false,
            },
        });
        let claims = verify(&c.api_secret, &token).unwrap();
        assert_eq!(claims["iss"], "devkey");
        assert_eq!(claims["sub"], "7");
        assert_eq!(claims["video"]["room"], "42");
        assert_eq!(claims["video"]["roomJoin"], true);
        assert_eq!(claims["video"]["canPublishData"], false);
        assert_eq!(claims["video"]["canPublishSources"], json!(["microphone"]));

        let muted = c.join_token(&JoinGrant {
            rights: PublishRights::default(),
            room: "42",
            identity: "7",
            name: "Alice",
            metadata: "{}",
        });
        assert_eq!(
            verify(&c.api_secret, &muted).unwrap()["video"]["canPublish"],
            false
        );
    }

    #[test]
    fn screen_share_audio_needs_the_microphone() {
        assert_eq!(
            PublishRights::ALL.token_sources(),
            ["microphone", "camera", "screen_share", "screen_share_audio"]
        );
        let no_mic = PublishRights {
            microphone: false,
            ..PublishRights::ALL
        };
        assert_eq!(no_mic.api_sources(), ["CAMERA", "SCREEN_SHARE"]);
    }

    #[test]
    fn webhook_signature() {
        let c = config();
        let body = br#"{"event":"participant_joined","room":{"name":"1"},"participant":{"sid":"PA_x","identity":"2"}}"#;
        let auth = sign(
            &c.api_secret,
            &json!({
                "iss": "devkey",
                "exp": now_secs() + 60,
                "sha256": STANDARD.encode(Sha256::digest(body)),
            }),
        );
        let event = c.verify_webhook(&auth, body).unwrap();
        assert_eq!(event.event, "participant_joined");
        assert_eq!(event.participant.unwrap().identity, "2");
        // Tampered body.
        assert!(c.verify_webhook(&auth, b"{}").is_none());
    }
}
