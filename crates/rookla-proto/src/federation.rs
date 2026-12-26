//! Federation payloads and the server-to-server (S2S) signature format.
//!
//! See `docs/PROTOCOL.md` for the full description.

use serde::{Deserialize, Serialize};

use crate::{Snowflake, UserId};

/// Implicit assertion of federation tokens. Distinct from access tokens, so
/// neither kind can be used in place of the other.
pub const FEDERATION_TOKEN_PURPOSE: &str = "rookla:federation:v1";

/// Maximum lifetime of a federation token in seconds.
pub const FEDERATION_TOKEN_MAX_TTL_SECS: u64 = 300;

/// Maximum accepted clock skew of signed S2S requests in seconds.
pub const S2S_MAX_SKEW_SECS: i64 = 300;

/// Header names of signed S2S requests.
pub mod headers {
    pub const ORIGIN: &str = "rookla-origin";
    pub const DESTINATION: &str = "rookla-destination";
    pub const TIMESTAMP: &str = "rookla-timestamp";
    pub const REQUEST_ID: &str = "rookla-request-id";
    pub const KEY_ID: &str = "rookla-key-id";
    pub const SIGNATURE: &str = "rookla-signature";
}

/// The exact bytes an S2S signature covers, one field per line:
///
/// ```text
/// rookla-s2s-v1
/// <METHOD>
/// <path>
/// <origin server name>
/// <destination server name>
/// <unix timestamp>
/// <request id>
/// <base64url(SHA-256(body)) without padding>
/// ```
pub fn s2s_signing_input(
    method: &str,
    path: &str,
    origin: &str,
    destination: &str,
    timestamp: i64,
    request_id: &str,
    body_digest_b64: &str,
) -> String {
    format!(
        "rookla-s2s-v1\n{}\n{path}\n{origin}\n{destination}\n{timestamp}\n{request_id}\n{body_digest_b64}",
        method.to_ascii_uppercase()
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FederationTokenRequest {
    /// Server name the token is meant for.
    pub audience: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FederationTokenResponse {
    pub token: String,
    pub audience: String,
    pub expires_in: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FederationSessionRequest {
    pub token: String,
}

/// A direct message channel hosted on another server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteDm {
    /// Server hosting the channel.
    pub server: String,
    /// Channel id on that server.
    pub channel_id: Snowflake,
    /// The other participant.
    pub with: UserId,
    pub with_display_name: String,
}

/// S2S: the origin server tells the destination that one of its users
/// opened a DM with one of the destination's users.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DmNotification {
    pub channel_id: Snowflake,
    pub from: UserId,
    pub from_display_name: String,
    pub to: UserId,
    /// The origin server vouches that sender and recipient share a guild
    /// hosted there (for the recipient's [`crate::moderation::DmPolicy`]).
    #[serde(default)]
    pub shares_guild: bool,
}

/// `POST /s2s/dm/block`: a user of the origin server blocked (or
/// unblocked) the other participant of a DM hosted on the receiving server.
/// While any participant blocks, nobody can send messages in the DM.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DmBlockNotification {
    pub channel_id: Snowflake,
    pub user: UserId,
    pub blocked: bool,
    /// Grows with every notification about the same thing: the receiver
    /// ignores one older than what it applied. Missing from older servers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<Snowflake>,
}

/// `POST /s2s/profile`: a user of the origin server changed their public
/// profile. Servers that know the user update their copy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileUpdate {
    pub user: UserId,
    pub display_name: String,
    /// Hash of the current avatar, `None` = no avatar.
    pub avatar: Option<String>,
    /// Hashes of the avatar frame and nameplate the user wears.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nameplate: Option<String>,
    /// Grows with every notification about the same thing: the receiver
    /// ignores one older than what it applied. Missing from older servers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<Snowflake>,
}

/// `POST /s2s/profile/query`: asks a user's home server for their
/// self-written profile ([`crate::api::UserProfile`]); 404 if unknown.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileQuery {
    pub user: UserId,
}

/// `POST /s2s/account-deleted`: a user of the origin server deleted their
/// account. Servers that know the user remove their memberships, sessions
/// and personal data there, and their messages if `delete_messages`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountDeleted {
    pub user: UserId,
    #[serde(default)]
    pub delete_messages: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Empty {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DmNotificationResponse {
    /// Display name of the recipient, so the origin can show it.
    pub display_name: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signing_input_is_stable() {
        let s = s2s_signing_input(
            "post",
            "/api/v0/s2s/dm",
            "a.org",
            "b.org",
            1700000000,
            "rid",
            "abc",
        );
        assert_eq!(
            s,
            "rookla-s2s-v1\nPOST\n/api/v0/s2s/dm\na.org\nb.org\n1700000000\nrid\nabc"
        );
    }
}
