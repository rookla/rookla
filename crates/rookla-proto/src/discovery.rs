//! Server discovery document served at `/.well-known/rookla`.

use serde::{Deserialize, Serialize};

/// Public discovery document every Rookla server publishes.
///
/// Other servers fetch it to find the API endpoint and the keys used to
/// verify federation tokens and signed requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WellKnown {
    /// Public server name, e.g. `chat.example.org`.
    pub server_name: String,
    /// Base URL of the client/federation API.
    pub api_base_url: String,
    /// Protocol version implemented by the server.
    pub protocol_version: String,
    /// Signing keys. Exactly one has no `retired_at`: the key the server
    /// signs with now. Retired keys stay published so device certificates
    /// they signed keep verifying.
    pub signing_keys: Vec<PublicSigningKey>,
}

/// Discovery delegation: served at `https://{server_name}/.well-known/rookla`
/// instead of a [`WellKnown`] when the server runs on another host, e.g.
/// `{"server_name": "example.org", "delegate_to": "chat.example.org"}`.
/// The delegate's own document must name the same `server_name`. Only one
/// hop is followed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WellKnownDelegation {
    pub server_name: String,
    /// Host (and optional port) serving the real discovery document.
    pub delegate_to: String,
}

/// A server's public signing key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicSigningKey {
    /// Stable key identifier, e.g. `ed25519:a1b2c3d4`.
    pub key_id: String,
    /// Algorithm name, currently always `ed25519`.
    pub algorithm: String,
    /// Raw public key, base64url without padding.
    pub public_key: String,
    /// Unix seconds when the key was replaced by a new one. A retired key
    /// only verifies device certificates issued before that time; signed
    /// requests and tokens are accepted for [`RETIRED_KEY_GRACE_SECS`]
    /// after it (in flight during the rotation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired_at: Option<i64>,
}

/// How long a retired key still verifies requests and tokens.
pub const RETIRED_KEY_GRACE_SECS: i64 = 60 * 60;
