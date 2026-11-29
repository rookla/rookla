//! Which servers this server federates with.

use std::collections::HashSet;

use anyhow::{bail, Context, Result};
use axum::http::StatusCode;
use opencom_proto::user_id::validate_server_name;

use crate::error::ApiError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FederationMode {
    /// Federate with every server not on the blocklist.
    Open,
    /// Federate only with servers on the allowlist (minus the blocklist).
    Allowlist,
    /// No federation at all.
    Closed,
}

#[derive(Debug, Clone)]
pub struct FederationConfig {
    pub mode: FederationMode,
    pub allowlist: HashSet<String>,
    pub blocklist: HashSet<String>,
    /// Allow plain HTTP and private/loopback addresses for outbound
    /// federation requests. Only for development and tests.
    pub insecure_http: bool,
}

impl Default for FederationConfig {
    fn default() -> Self {
        Self {
            mode: FederationMode::Open,
            allowlist: HashSet::new(),
            blocklist: HashSet::new(),
            insecure_http: false,
        }
    }
}

fn parse_list(var: &str) -> Result<HashSet<String>> {
    let raw = std::env::var(var).unwrap_or_default();
    raw.split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .map(|s| {
            validate_server_name(&s)
                .with_context(|| format!("invalid server name {s:?} in {var}"))?;
            Ok(s)
        })
        .collect()
}

impl FederationConfig {
    /// Reads `OPENCOM_FEDERATION` (`open` | `allowlist` | `closed`),
    /// `OPENCOM_FEDERATION_ALLOWLIST`, `OPENCOM_FEDERATION_BLOCKLIST`
    /// (comma-separated server names) and `OPENCOM_FEDERATION_INSECURE_HTTP`.
    pub fn from_env() -> Result<Self> {
        let mode = match std::env::var("OPENCOM_FEDERATION")
            .unwrap_or_else(|_| "open".into())
            .as_str()
        {
            "open" => FederationMode::Open,
            "allowlist" => FederationMode::Allowlist,
            "closed" => FederationMode::Closed,
            other => bail!("OPENCOM_FEDERATION must be open, allowlist or closed, got {other:?}"),
        };
        let insecure_http = matches!(
            std::env::var("OPENCOM_FEDERATION_INSECURE_HTTP").as_deref(),
            Ok("true" | "1")
        );
        if insecure_http {
            tracing::warn!(
                "OPENCOM_FEDERATION_INSECURE_HTTP is enabled; never use this in production"
            );
        }
        Ok(Self {
            mode,
            allowlist: parse_list("OPENCOM_FEDERATION_ALLOWLIST")?,
            blocklist: parse_list("OPENCOM_FEDERATION_BLOCKLIST")?,
            insecure_http,
        })
    }

    /// Whether federation with `server` is permitted.
    pub fn allows(&self, server: &str) -> bool {
        let server = server.to_ascii_lowercase();
        if self.blocklist.contains(&server) {
            return false;
        }
        match self.mode {
            FederationMode::Open => true,
            FederationMode::Allowlist => self.allowlist.contains(&server),
            FederationMode::Closed => false,
        }
    }

    /// Like [`allows`](Self::allows) but as an API error.
    pub fn check(&self, server: &str) -> Result<(), ApiError> {
        if self.allows(server) {
            Ok(())
        } else {
            Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "federation_denied",
                format!("this server does not federate with {server}"),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(mode: FederationMode, allow: &[&str], block: &[&str]) -> FederationConfig {
        FederationConfig {
            mode,
            allowlist: allow.iter().map(|s| s.to_string()).collect(),
            blocklist: block.iter().map(|s| s.to_string()).collect(),
            insecure_http: false,
        }
    }

    #[test]
    fn modes() {
        let open = cfg(FederationMode::Open, &[], &["evil.org"]);
        assert!(open.allows("good.org"));
        assert!(!open.allows("EVIL.org"));

        let allow = cfg(
            FederationMode::Allowlist,
            &["friend.org", "evil.org"],
            &["evil.org"],
        );
        assert!(allow.allows("friend.org"));
        assert!(!allow.allows("stranger.org"));
        assert!(!allow.allows("evil.org"), "blocklist wins");

        let closed = cfg(FederationMode::Closed, &["friend.org"], &[]);
        assert!(!closed.allows("friend.org"));
    }
}
