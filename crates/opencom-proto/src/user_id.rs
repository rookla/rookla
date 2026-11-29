//! Federated user identifiers of the form `@localpart:server.name`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Maximum length of the localpart.
pub const MAX_LOCALPART_LEN: usize = 32;
/// Maximum length of a server name (DNS limit).
pub const MAX_SERVER_NAME_LEN: usize = 253;

/// A globally unique, federated user id: `@alice:chat.example.org`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UserId {
    localpart: String,
    server_name: String,
}

/// Reasons a user id can be rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UserIdError {
    #[error("user id must start with '@'")]
    MissingSigil,
    #[error("user id must contain ':' separating localpart and server")]
    MissingServer,
    #[error("localpart must be 1-{MAX_LOCALPART_LEN} chars of [a-z0-9._-]")]
    InvalidLocalpart,
    #[error("server name is not a valid host name")]
    InvalidServerName,
}

impl UserId {
    /// Creates and validates a user id from its parts.
    pub fn new(localpart: &str, server_name: &str) -> Result<Self, UserIdError> {
        validate_localpart(localpart)?;
        validate_server_name(server_name)?;
        Ok(Self {
            localpart: localpart.to_owned(),
            server_name: server_name.to_ascii_lowercase(),
        })
    }

    pub fn localpart(&self) -> &str {
        &self.localpart
    }

    pub fn server_name(&self) -> &str {
        &self.server_name
    }
}

/// Validates a localpart: lowercase ASCII letters, digits, `.`, `_`, `-`.
pub fn validate_localpart(localpart: &str) -> Result<(), UserIdError> {
    let ok = !localpart.is_empty()
        && localpart.len() <= MAX_LOCALPART_LEN
        && localpart
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(UserIdError::InvalidLocalpart)
    }
}

/// Validates a server name: DNS host name with optional `:port`.
pub fn validate_server_name(server_name: &str) -> Result<(), UserIdError> {
    if server_name.len() > MAX_SERVER_NAME_LEN {
        return Err(UserIdError::InvalidServerName);
    }
    let (host, port) = match server_name.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (server_name, None),
    };
    if let Some(p) = port {
        if p.parse::<u16>().map_or(true, |p| p == 0) {
            return Err(UserIdError::InvalidServerName);
        }
    }
    let label_ok = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if host.is_empty() || !host.split('.').all(label_ok) {
        return Err(UserIdError::InvalidServerName);
    }
    Ok(())
}

impl fmt::Display for UserId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "@{}:{}", self.localpart, self.server_name)
    }
}

impl FromStr for UserId {
    type Err = UserIdError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let rest = s.strip_prefix('@').ok_or(UserIdError::MissingSigil)?;
        let (localpart, server) = rest.split_once(':').ok_or(UserIdError::MissingServer)?;
        Self::new(localpart, server)
    }
}

impl Serialize for UserId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for UserId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_ids() {
        let id: UserId = "@alice:chat.example.org".parse().unwrap();
        assert_eq!(id.localpart(), "alice");
        assert_eq!(id.server_name(), "chat.example.org");
        assert_eq!(id.to_string(), "@alice:chat.example.org");

        let with_port: UserId = "@bob_1:localhost:8080".parse().unwrap();
        assert_eq!(with_port.server_name(), "localhost:8080");
    }

    #[test]
    fn rejects_invalid_ids() {
        use UserIdError::*;
        assert_eq!("alice:x.org".parse::<UserId>(), Err(MissingSigil));
        assert_eq!("@alice".parse::<UserId>(), Err(MissingServer));
        assert_eq!("@Alice:x.org".parse::<UserId>(), Err(InvalidLocalpart));
        assert_eq!("@:x.org".parse::<UserId>(), Err(InvalidLocalpart));
        assert_eq!("@a:-bad.org".parse::<UserId>(), Err(InvalidServerName));
        assert_eq!("@a:x.org:0".parse::<UserId>(), Err(InvalidServerName));
        assert_eq!("@a:x..org".parse::<UserId>(), Err(InvalidServerName));
    }
}
