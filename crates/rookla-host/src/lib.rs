//! Runs a complete Rookla instance on one computer: the engine of the
//! server app (one-click self-hosting, milestone M7).
//!
//! It supervises a bundled PostgreSQL, the `rookla-server` binary and
//! optionally LiveKit as child processes, and puts an "edge" in front of
//! them: a small HTTPS server with certificates from Let's Encrypt (or a
//! self-signed one in LAN mode) that serves the web client and forwards
//! the API, the gateway and LiveKit signalling, like Caddy does in the
//! Docker setup. Ports are opened on the router with UPnP when possible.

pub mod backup;
pub mod edge;
mod fsutil;
pub mod host;
pub mod logs;
pub mod paths;
pub mod pg_upgrade;
pub mod postgres;
pub mod process;
pub mod selftest;
pub mod settings;
pub mod upnp;

pub use host::{Host, Status};
pub use paths::{Binaries, Layout};
pub use settings::Settings;

/// Random bytes as base64url without padding.
pub fn random_token(bytes: usize) -> anyhow::Result<String> {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|e| anyhow::anyhow!("rng failed: {e}"))?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}
