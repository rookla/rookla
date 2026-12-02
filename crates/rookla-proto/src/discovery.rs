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
    /// Currently valid signing keys.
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
}
