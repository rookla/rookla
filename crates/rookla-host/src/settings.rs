//! The host's configuration (`settings.json`), written by the setup
//! wizard. Secrets are generated once and kept.

use std::net::IpAddr;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// How the server is reached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Mode {
    /// Reachable from the internet under the user's own domain, with a
    /// certificate from Let's Encrypt. Federation as configured.
    Internet {
        /// The domain pointing at this computer (DynDNS or own domain).
        domain: String,
        /// Contact address for Let's Encrypt (optional).
        #[serde(default)]
        acme_email: Option<String>,
        /// Use the Let's Encrypt staging environment (for testing).
        #[serde(default)]
        acme_staging: bool,
    },
    /// Only reachable in the local network, with a self-signed
    /// certificate. No federation.
    Lan {
        /// Address the others use: an IP address or a host name.
        host: String,
    },
}

/// Who may create accounts (`ROOKLA_REGISTRATION`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Registration {
    Open,
    Invite,
    Closed,
}

impl Registration {
    pub fn as_env(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Invite => "invite",
            Self::Closed => "closed",
        }
    }
}

/// Which other Rookla servers this one talks to (`ROOKLA_FEDERATION`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FederationMode {
    /// Every server not on the blocklist.
    #[default]
    Open,
    /// Only servers on the allowlist.
    Allowlist,
    /// None: users of other servers can't join, and local users can't
    /// join communities on other servers.
    Closed,
}

impl FederationMode {
    pub fn as_env(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Allowlist => "allowlist",
            Self::Closed => "closed",
        }
    }
}

/// Federation policy (internet mode only; LAN mode never federates).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederationSettings {
    pub mode: FederationMode,
    /// Server names (`chat.example.org` or `host:port`) for `allowlist`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowlist: Vec<String>,
    /// Server names never federated with, in every mode.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocklist: Vec<String>,
}

/// Parses a list of server names separated by commas, spaces or line
/// breaks: lowercased, deduplicated, each one checked.
pub fn parse_server_list(raw: &str) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for name in raw
        .split(|c: char| c == ',' || c.is_whitespace())
        .map(|s| s.trim().trim_end_matches('.').to_ascii_lowercase())
        .filter(|s| !s.is_empty())
    {
        if rookla_proto::user_id::validate_server_name(&name).is_err() {
            anyhow::bail!("{name:?} is not a server name (like chat.example.org)");
        }
        if !out.contains(&name) {
            out.push(name);
        }
    }
    Ok(out)
}

/// Ports. Only `https` and the two voice ports are reachable from
/// outside; the others listen on 127.0.0.1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ports {
    /// The public HTTPS port (web client, API, voice signalling).
    pub https: u16,
    /// `rookla-server` (loopback).
    pub server: u16,
    /// PostgreSQL (loopback).
    pub postgres: u16,
    /// LiveKit HTTP/WebSocket (loopback; reached through the edge).
    pub livekit: u16,
    /// LiveKit media over TCP (public).
    pub voice_tcp: u16,
    /// LiveKit media over UDP, all participants on one port (public).
    pub voice_udp: u16,
}

impl Default for Ports {
    fn default() -> Self {
        Self {
            https: 443,
            server: 18080,
            postgres: 15432,
            livekit: 17880,
            voice_tcp: 7881,
            voice_udp: 7882,
        }
    }
}

/// Generated secrets.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Secrets {
    pub db_password: String,
    pub livekit_key: String,
    pub livekit_secret: String,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secrets { .. }")
    }
}

impl Secrets {
    pub fn generate() -> Result<Self> {
        Ok(Self {
            db_password: crate::random_token(24)?,
            livekit_key: format!("API{}", crate::random_token(9)?),
            livekit_secret: crate::random_token(32)?,
        })
    }
}

/// Automatic backups.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupSettings {
    /// Make a backup every day while the server runs.
    pub daily: bool,
    /// How many automatic backups to keep.
    pub keep: u32,
}

impl Default for BackupSettings {
    fn default() -> Self {
        Self {
            daily: true,
            keep: 7,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub mode: Mode,
    /// Username of the operator (`ROOKLA_ADMINS`).
    pub admin: String,
    pub registration: Registration,
    /// Federation with other servers (ignored in LAN mode).
    #[serde(default)]
    pub federation: FederationSettings,
    /// Voice and video channels (LiveKit).
    pub voice: bool,
    /// Open the ports on the router with UPnP.
    pub upnp: bool,
    /// The router's address, when it isn't found automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upnp_gateway: Option<IpAddr>,
    #[serde(default)]
    pub ports: Ports,
    pub secrets: Secrets,
    #[serde(default)]
    pub backup: BackupSettings,
    /// The setup wizard finished (operator account created).
    #[serde(default = "yes")]
    pub setup_done: bool,
    /// The operator account the host created itself (its username). Only
    /// this account gets operator rights: an existing account with the
    /// configured name never counts as the operator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_created: Option<String>,
}

fn yes() -> bool {
    true
}

impl Settings {
    pub fn new(mode: Mode, admin: &str) -> Result<Self> {
        let upnp = matches!(mode, Mode::Internet { .. });
        Ok(Self {
            mode,
            admin: admin.to_owned(),
            registration: Registration::Invite,
            federation: FederationSettings::default(),
            voice: true,
            upnp,
            upnp_gateway: None,
            ports: Ports::default(),
            secrets: Secrets::generate()?,
            backup: BackupSettings::default(),
            setup_done: false,
            admin_created: None,
        })
    }

    /// Whether the operator account was created by the host.
    pub fn admin_ready(&self) -> bool {
        self.admin_created.as_deref() == Some(self.admin.as_str())
    }

    /// The registration mode the server runs with. Until the operator
    /// account exists, closed registration runs as invite-only, since the
    /// host creates the account with a one-time invite.
    pub fn effective_registration(&self) -> Registration {
        match self.registration {
            Registration::Closed if !self.admin_ready() => Registration::Invite,
            r => r,
        }
    }

    pub fn load(path: &Path) -> Result<Option<Self>> {
        match std::fs::read(path) {
            Ok(bytes) => {
                let mut s: Self = serde_json::from_slice(&bytes)
                    .with_context(|| format!("reading {}", path.display()))?;
                // Written before the host recorded the account it created:
                // a finished setup always created the operator.
                if s.admin_created.is_none() && s.setup_done {
                    s.admin_created = Some(s.admin.clone());
                }
                Ok(Some(s))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// The database password in a settings file that can't be read as a
    /// whole, so that a restore can still open the database.
    pub fn salvage_db_password(path: &Path) -> Option<String> {
        let text = String::from_utf8_lossy(&std::fs::read(path).ok()?).into_owned();
        let rest = text.split_once("\"db_password\"")?.1.trim_start();
        let rest = rest.strip_prefix(':')?.trim_start().strip_prefix('"')?;
        let (password, _) = rest.split_once('"')?;
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        (!password.is_empty() && password.chars().all(plain)).then(|| password.to_owned())
    }

    /// Writes atomically (temporary file, then rename).
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        crate::fsutil::write_private(&tmp, &serde_json::to_vec_pretty(self)?)?;
        crate::fsutil::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
    }

    /// Checks names and ports.
    pub fn validate(&self) -> Result<()> {
        rookla_localpart_ok(&self.admin).context("invalid operator username")?;
        match &self.mode {
            Mode::Internet { domain, .. } => {
                anyhow::ensure!(
                    is_domain(domain),
                    "{domain:?} is not a domain name (like chat.example.org)"
                );
            }
            Mode::Lan { host } => {
                anyhow::ensure!(
                    host.parse::<IpAddr>().is_ok() || is_hostname(host),
                    "{host:?} is neither an IP address nor a host name"
                );
            }
        }
        let fed = &self.federation;
        for name in fed.allowlist.iter().chain(&fed.blocklist) {
            anyhow::ensure!(
                parse_server_list(name)?.len() == 1,
                "{name:?} is not a server name"
            );
        }
        let p = &self.ports;
        let all = [
            p.https,
            p.server,
            p.postgres,
            p.livekit,
            p.voice_tcp,
            p.voice_udp,
        ];
        anyhow::ensure!(all.iter().all(|&x| x != 0), "ports must not be 0");
        let tcp = [p.https, p.server, p.postgres, p.livekit, p.voice_tcp];
        for (i, a) in tcp.iter().enumerate() {
            anyhow::ensure!(!tcp[i + 1..].contains(a), "port {a} is used twice");
        }
        Ok(())
    }

    /// The host name clients use.
    pub fn host(&self) -> &str {
        match &self.mode {
            Mode::Internet { domain, .. } => domain,
            Mode::Lan { host } => host,
        }
    }

    /// `host` or `host:port`, as in URLs (IPv6 in brackets).
    pub fn authority(&self) -> String {
        let host = self.host();
        let host = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_owned()
        };
        if self.ports.https == 443 {
            host
        } else {
            format!("{host}:{}", self.ports.https)
        }
    }

    /// The public URL of the web client and API.
    pub fn public_url(&self) -> String {
        format!("https://{}", self.authority())
    }

    /// The server name in user ids (`@alice:<server name>`).
    pub fn server_name(&self) -> String {
        // IPv6 addresses can't be server names; LAN mode with IPv6 is not offered.
        self.authority()
    }

    pub fn is_lan(&self) -> bool {
        matches!(self.mode, Mode::Lan { .. })
    }

    /// The federation mode the server runs with: always closed in LAN mode.
    pub fn federation_mode(&self) -> FederationMode {
        if self.is_lan() {
            FederationMode::Closed
        } else {
            self.federation.mode
        }
    }

    /// Whether voice can run (enabled and LiveKit bundled).
    pub fn voice_enabled(&self, livekit_available: bool) -> bool {
        self.voice && livekit_available
    }
}

fn rookla_localpart_ok(name: &str) -> Result<()> {
    anyhow::ensure!(
        !name.is_empty()
            && name.len() <= 32
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b)),
        "usernames may only contain a-z, 0-9, . _ - (max. 32)"
    );
    Ok(())
}

fn is_hostname(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// A public domain: a host name with at least two labels, not an IP.
pub fn is_domain(s: &str) -> bool {
    is_hostname(s) && s.contains('.') && s.parse::<IpAddr>().is_err() && !s.ends_with(".local")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_password_in_damaged_settings() {
        let path = std::env::temp_dir().join(format!("rookla-broken-{}.json", std::process::id()));
        let s = Settings::new(
            Mode::Lan {
                host: "localhost".into(),
            },
            "admin",
        )
        .unwrap();
        s.save(&path).unwrap();
        let whole = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{whole} trailing")).unwrap();
        assert!(Settings::load(&path).is_err());
        assert_eq!(
            Settings::salvage_db_password(&path),
            Some(s.secrets.db_password)
        );
        std::fs::write(&path, "{\"db_password\": \"half").unwrap();
        assert_eq!(Settings::salvage_db_password(&path), None);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(Settings::salvage_db_password(&path), None);
    }

    #[test]
    fn urls_and_names() {
        let mut s = Settings::new(
            Mode::Internet {
                domain: "chat.example.org".into(),
                acme_email: None,
                acme_staging: false,
            },
            "admin",
        )
        .unwrap();
        s.validate().unwrap();
        assert_eq!(s.public_url(), "https://chat.example.org");
        assert_eq!(s.server_name(), "chat.example.org");
        s.ports.https = 8443;
        assert_eq!(s.public_url(), "https://chat.example.org:8443");
        assert_eq!(s.server_name(), "chat.example.org:8443");

        let lan = Settings::new(
            Mode::Lan {
                host: "192.168.1.20".into(),
            },
            "admin",
        )
        .unwrap();
        lan.validate().unwrap();
        assert!(!lan.upnp);
        assert_eq!(lan.server_name(), "192.168.1.20");
    }

    #[test]
    fn rejects_bad_input() {
        let mut s = Settings::new(
            Mode::Internet {
                domain: "localhost".into(),
                acme_email: None,
                acme_staging: false,
            },
            "admin",
        )
        .unwrap();
        assert!(s.validate().is_err(), "not a public domain");
        s.mode = Mode::Lan {
            host: "pc.local".into(),
        };
        s.validate().unwrap();
        s.admin = "Admin".into();
        assert!(s.validate().is_err());
        s.admin = "admin".into();
        s.ports.server = s.ports.https;
        assert!(s.validate().is_err());
    }

    #[test]
    fn federation() {
        assert_eq!(
            parse_server_list(" Chat.Example.org, friends.net:8443\nchat.example.org. ").unwrap(),
            ["chat.example.org", "friends.net:8443"]
        );
        assert!(parse_server_list("").unwrap().is_empty());
        assert!(parse_server_list("https://evil.org").is_err());
        assert!(parse_server_list("bad_name.org").is_err());

        let mut s = Settings::new(
            Mode::Internet {
                domain: "chat.example.org".into(),
                acme_email: None,
                acme_staging: false,
            },
            "admin",
        )
        .unwrap();
        assert_eq!(s.federation_mode(), FederationMode::Open);
        s.federation.mode = FederationMode::Allowlist;
        s.federation.allowlist = vec!["friends.net".into()];
        s.validate().unwrap();
        assert_eq!(s.federation_mode(), FederationMode::Allowlist);
        s.federation.blocklist = vec!["not a name".into()];
        assert!(s.validate().is_err());
        s.federation.blocklist.clear();
        s.mode = Mode::Lan {
            host: "10.0.0.2".into(),
        };
        assert_eq!(
            s.federation_mode(),
            FederationMode::Closed,
            "LAN never federates"
        );

        // Settings written before federation was configurable load as open.
        let mut json = serde_json::to_value(&s).unwrap();
        json.as_object_mut().unwrap().remove("federation");
        let old: Settings = serde_json::from_value(json).unwrap();
        assert_eq!(old.federation, FederationSettings::default());
    }

    #[test]
    fn closed_registration_until_the_operator_exists() {
        let mut s = Settings::new(
            Mode::Lan {
                host: "10.0.0.2".into(),
            },
            "op",
        )
        .unwrap();
        s.registration = Registration::Closed;
        assert_eq!(s.effective_registration(), Registration::Invite);
        s.admin_created = Some("op".into());
        assert_eq!(s.effective_registration(), Registration::Closed);
        // Renaming the operator needs a new account.
        s.admin = "other".into();
        assert!(!s.admin_ready());
        assert_eq!(s.effective_registration(), Registration::Invite);
        s.registration = Registration::Open;
        assert_eq!(s.effective_registration(), Registration::Open);
    }

    #[test]
    fn round_trip() {
        let dir = std::env::temp_dir().join(format!("rookla-host-settings-{}", std::process::id()));
        let path = dir.join("settings.json");
        let s = Settings::new(
            Mode::Lan {
                host: "10.0.0.2".into(),
            },
            "op",
        )
        .unwrap();
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), Some(s.clone()));

        // Settings from before `admin_created`: a finished setup counts as
        // created, an unfinished one doesn't.
        let mut json = serde_json::to_value(&s).unwrap();
        json["setup_done"] = true.into();
        std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        assert!(Settings::load(&path).unwrap().unwrap().admin_ready());
        json["setup_done"] = false.into();
        std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        assert!(!Settings::load(&path).unwrap().unwrap().admin_ready());
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), None);
    }
}
