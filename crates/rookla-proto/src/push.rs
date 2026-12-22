//! Push notifications for mobile devices.
//!
//! A device registers with its user's **home server** only. Servers hosting
//! guilds or DMs the user takes part in decide who gets notified and send a
//! signed [`PushNotice`] to each recipient's home server (`POST /s2s/push`);
//! local recipients are handled directly. The home server encrypts the
//! [`PushNotification`] for each device (Web Push message encryption,
//! RFC 8291, `aes128gcm`) and hands the ciphertext either to a push gateway
//! (FCM, [`GatewayPushRequest`]) or straight to a UnifiedPush endpoint
//! (RFC 8030). Gateways and distributors only ever see ciphertext.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::{Snowflake, UserId};

/// How a device receives pushes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushKind {
    /// Firebase Cloud Messaging through the server's push gateway; the
    /// endpoint is the FCM registration token.
    Fcm,
    /// UnifiedPush (e.g. ntfy); the endpoint is the distributor's URL and
    /// the home server posts to it directly.
    #[serde(rename = "unifiedpush")]
    UnifiedPush,
}

/// `POST /users/@me/push-devices`: registers (or refreshes) a device of the
/// current session. Registering the same endpoint again replaces its keys.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterPushDeviceRequest {
    pub kind: PushKind,
    /// FCM registration token or UnifiedPush endpoint URL.
    pub endpoint: String,
    /// The device's P-256 public key, uncompressed (65 bytes), base64url.
    pub p256dh: String,
    /// The device's 16-byte authentication secret, base64url.
    pub auth: String,
}

/// `PUT /push-devices/endpoint`: a device whose endpoint changed while the
/// app was closed moves its registration. Needs no session; the old
/// endpoint together with its secret proves that it is the device.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MovePushDeviceRequest {
    /// The endpoint as registered.
    pub endpoint: String,
    /// The secret registered with it.
    pub auth: String,
    /// The new registration, of the same kind.
    pub new: RegisterPushDeviceRequest,
}

/// A registered device as returned to its owner (the endpoint and keys are
/// never sent back).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushDevice {
    pub id: Snowflake,
    pub kind: PushKind,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// Whether this device belongs to the session making the request.
    #[serde(default)]
    pub current: bool,
}

/// What a notification is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushEvent {
    /// A new message.
    Message,
    /// Someone started a call in a DM.
    Call,
}

/// The sender of the message or the caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushAuthor {
    pub id: UserId,
    pub display_name: String,
}

/// The notification a device decrypts. Kept small: an encrypted push has
/// to fit into 4 KiB including base64 and encryption overhead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushNotification {
    pub event: PushEvent,
    /// Server hosting the channel (the app uses its session there).
    pub server: String,
    pub channel_id: Snowflake,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<Snowflake>,
    /// Set for guild channels; `None` for DMs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<Snowflake>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guild_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_name: Option<String>,
    pub author: PushAuthor,
    /// Shortened plaintext with mentions resolved to names; `None` for
    /// encrypted messages (the app decrypts them itself), calls and
    /// messages that only carry files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// The message is end-to-end encrypted.
    #[serde(default)]
    pub encrypted: bool,
    /// The recipient was mentioned (directly, by role, @everyone or @here).
    #[serde(default)]
    pub mention: bool,
}

/// Longest [`PushNotification::body`] in characters.
pub const PUSH_BODY_MAX: usize = 300;

/// `POST /s2s/push` (signed): the origin server hosts a channel where
/// something happened that the listed users of the destination should be
/// notified about. The destination checks that the users are its own and
/// pushes to their devices; it may ignore the notice (e.g. push disabled).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushNotice {
    pub users: Vec<UserId>,
    pub notification: PushNotification,
}

/// Most users in one [`PushNotice`].
pub const PUSH_NOTICE_MAX_USERS: usize = 1000;

/// How urgently a push should be delivered (RFC 8030 `Urgency`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushUrgency {
    Normal,
    High,
}

/// `POST /v1/push` on a push gateway: deliver one encrypted payload to one
/// FCM registration token.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatewayPushRequest {
    pub token: String,
    /// The RFC 8291 `aes128gcm` body, base64url without padding.
    pub payload: String,
    pub urgency: PushUrgency,
    /// Seconds the push may wait for an offline device.
    pub ttl: u32,
}

/// Error `code` a gateway returns (with HTTP 410) when the token is no
/// longer valid; the home server then forgets the device.
pub const GATEWAY_UNREGISTERED: &str = "unregistered";

/// Largest encrypted payload (bytes, before base64) a gateway accepts.
/// FCM data messages are limited to 4 KiB; base64 adds a third.
pub const GATEWAY_PAYLOAD_MAX: usize = 2400;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_use_stable_names() {
        assert_eq!(serde_json::to_string(&PushKind::Fcm).unwrap(), "\"fcm\"");
        assert_eq!(
            serde_json::to_string(&PushKind::UnifiedPush).unwrap(),
            "\"unifiedpush\""
        );
    }

    #[test]
    fn notification_leaves_out_empty_fields() {
        let n = PushNotification {
            event: PushEvent::Call,
            server: "a.example".into(),
            channel_id: Snowflake(5),
            message_id: None,
            guild_id: None,
            guild_name: None,
            channel_name: None,
            author: PushAuthor {
                id: "@alice:a.example".parse().unwrap(),
                display_name: "Alice".into(),
            },
            body: None,
            encrypted: false,
            mention: false,
        };
        let json = serde_json::to_string(&n).unwrap();
        assert!(!json.contains("guild_id"));
        assert!(!json.contains("body"));
        assert_eq!(serde_json::from_str::<PushNotification>(&json).unwrap(), n);
    }
}
