//! Server configuration, read from environment variables.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use anyhow::{Context, Result};
use opencom_proto::user_id::{validate_localpart, validate_server_name};

use crate::ratelimit::{RateLimits, Rule};

/// Runtime configuration of an OpenCom server.
#[derive(Debug, Clone)]
pub struct Config {
    /// Public server name used in user ids, e.g. `chat.example.org`.
    pub server_name: String,
    /// Address the HTTP listener binds to.
    pub bind_addr: SocketAddr,
    /// Public base URL of the API as seen by clients and other servers.
    pub public_url: String,
    /// Directory for persistent data such as the signing key.
    pub data_dir: PathBuf,
    /// PostgreSQL connection string.
    pub database_url: String,
    /// Snowflake worker id, unique per server process in a cluster.
    pub worker_id: u16,
    /// Whether anyone may create an account.
    pub registration_open: bool,
    /// Usernames of local server operators (`OPENCOM_ADMINS`).
    pub admins: Vec<String>,
    /// Reverse proxy whose `X-Forwarded-For` header is trusted.
    pub trusted_proxy: Option<IpAddr>,
    /// Rate limits and abuse limits.
    pub limits: RateLimits,
    /// Federation policy (see `OPENCOM_FEDERATION*` variables).
    pub federation: crate::federation::FederationConfig,
    /// LiveKit deployment for voice channels; `None` disables voice.
    pub voice: Option<crate::voice::VoiceConfig>,
}

impl Config {
    /// Loads the configuration from `OPENCOM_*` environment variables.
    ///
    /// | Variable              | Default                  |
    /// |-----------------------|--------------------------|
    /// | `OPENCOM_SERVER_NAME` | `localhost:8080`         |
    /// | `OPENCOM_BIND`        | `127.0.0.1:8080`         |
    /// | `OPENCOM_PUBLIC_URL`  | `http://<server_name>`   |
    /// | `OPENCOM_DATA_DIR`    | `./data`                 |
    /// | `DATABASE_URL`        | local dev database       |
    /// | `OPENCOM_WORKER_ID`   | `0`                      |
    /// | `OPENCOM_REGISTRATION`| `open` or `closed`       |
    /// | `OPENCOM_ADMINS`      | empty (comma separated usernames) |
    /// | `OPENCOM_TRUSTED_PROXY` | none (IP of a reverse proxy) |
    /// | `OPENCOM_RATE_LIMITS` | `on` or `off`            |
    /// | `OPENCOM_RATE_LIMIT_<KIND>` | `<count>/<seconds>`, kinds: AUTH, MESSAGES, INVITES, GUILDS, DMS, REPORTS, FEDERATION, GATEWAY |
    /// | `OPENCOM_RATE_LIMIT_VOICE` | voice join tokens per user |
    /// | `OPENCOM_MAX_GATEWAY_CONNECTIONS` | `10` per user |
    /// | `OPENCOM_LIVEKIT_URL` | none: voice disabled (`wss://` URL clients connect to) |
    /// | `OPENCOM_LIVEKIT_API_URL` | `OPENCOM_LIVEKIT_URL` with `http(s)://` |
    /// | `OPENCOM_LIVEKIT_API_KEY`, `OPENCOM_LIVEKIT_API_SECRET` | required with a URL |
    pub fn from_env() -> Result<Self> {
        let server_name = env_or("OPENCOM_SERVER_NAME", "localhost:8080");
        validate_server_name(&server_name)
            .with_context(|| format!("invalid OPENCOM_SERVER_NAME {server_name:?}"))?;

        let bind_addr = env_or("OPENCOM_BIND", "127.0.0.1:8080")
            .parse()
            .context("invalid OPENCOM_BIND")?;

        let public_url = std::env::var("OPENCOM_PUBLIC_URL")
            .unwrap_or_else(|_| format!("http://{server_name}"))
            .trim_end_matches('/')
            .to_owned();

        let data_dir = PathBuf::from(env_or("OPENCOM_DATA_DIR", "./data"));

        let database_url = env_or(
            "DATABASE_URL",
            "postgres://opencom:opencom-dev-only@127.0.0.1:5432/opencom",
        );

        let worker_id = env_or("OPENCOM_WORKER_ID", "0")
            .parse::<u16>()
            .ok()
            .filter(|id| *id <= opencom_proto::id::MAX_WORKER_ID)
            .context("OPENCOM_WORKER_ID must be 0-1023")?;

        let registration_open = match env_or("OPENCOM_REGISTRATION", "open").as_str() {
            "open" => true,
            "closed" => false,
            other => anyhow::bail!("OPENCOM_REGISTRATION must be open or closed, got {other:?}"),
        };

        let admins = std::env::var("OPENCOM_ADMINS")
            .unwrap_or_default()
            .split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(|s| {
                validate_localpart(&s)
                    .map(|()| s.clone())
                    .with_context(|| format!("invalid username {s:?} in OPENCOM_ADMINS"))
            })
            .collect::<Result<Vec<_>>>()?;

        let trusted_proxy = match std::env::var("OPENCOM_TRUSTED_PROXY") {
            Ok(v) if !v.trim().is_empty() => {
                Some(v.trim().parse().context("invalid OPENCOM_TRUSTED_PROXY")?)
            }
            _ => None,
        };

        let limits = limits_from_env()?;

        Ok(Self {
            server_name,
            bind_addr,
            public_url,
            data_dir,
            database_url,
            worker_id,
            registration_open,
            admins,
            trusted_proxy,
            limits,
            federation: crate::federation::FederationConfig::from_env()?,
            voice: voice_from_env()?,
        })
    }
}

fn limits_from_env() -> Result<RateLimits> {
    let enabled = match env_or("OPENCOM_RATE_LIMITS", "on").as_str() {
        "on" => true,
        "off" => false,
        other => anyhow::bail!("OPENCOM_RATE_LIMITS must be on or off, got {other:?}"),
    };
    let mut limits = RateLimits {
        enabled,
        ..RateLimits::default()
    };
    let rule = |kind: &str, current: Rule| -> Result<Rule> {
        match std::env::var(format!("OPENCOM_RATE_LIMIT_{kind}")) {
            Ok(v) => v.parse().map_err(|e: String| anyhow::anyhow!(e)),
            Err(_) => Ok(current),
        }
    };
    limits.auth = rule("AUTH", limits.auth)?;
    limits.messages = rule("MESSAGES", limits.messages)?;
    limits.invites = rule("INVITES", limits.invites)?;
    limits.guilds = rule("GUILDS", limits.guilds)?;
    limits.dms = rule("DMS", limits.dms)?;
    limits.reports = rule("REPORTS", limits.reports)?;
    limits.federation = rule("FEDERATION", limits.federation)?;
    limits.gateway = rule("GATEWAY", limits.gateway)?;
    limits.voice = rule("VOICE", limits.voice)?;
    limits.keys = rule("KEYS", limits.keys)?;
    if let Ok(v) = std::env::var("OPENCOM_MAX_GATEWAY_CONNECTIONS") {
        limits.gateway_connections = v
            .parse()
            .ok()
            .filter(|n| *n > 0)
            .context("OPENCOM_MAX_GATEWAY_CONNECTIONS must be a positive number")?;
    }
    Ok(limits)
}

fn voice_from_env() -> Result<Option<crate::voice::VoiceConfig>> {
    let url = match std::env::var("OPENCOM_LIVEKIT_URL") {
        Ok(v) if !v.trim().is_empty() => v.trim().trim_end_matches('/').to_owned(),
        _ => return Ok(None),
    };
    let api_url = match std::env::var("OPENCOM_LIVEKIT_API_URL") {
        Ok(v) if !v.trim().is_empty() => v.trim().trim_end_matches('/').to_owned(),
        _ => {
            if let Some(rest) = url.strip_prefix("wss://") {
                format!("https://{rest}")
            } else if let Some(rest) = url.strip_prefix("ws://") {
                format!("http://{rest}")
            } else {
                anyhow::bail!("OPENCOM_LIVEKIT_URL must start with ws:// or wss://");
            }
        }
    };
    let api_key = std::env::var("OPENCOM_LIVEKIT_API_KEY")
        .ok()
        .filter(|v| !v.is_empty())
        .context("OPENCOM_LIVEKIT_API_KEY is required with OPENCOM_LIVEKIT_URL")?;
    let api_secret = std::env::var("OPENCOM_LIVEKIT_API_SECRET")
        .ok()
        .filter(|v| v.len() >= 32)
        .context(
            "OPENCOM_LIVEKIT_API_SECRET (at least 32 characters) is required with OPENCOM_LIVEKIT_URL",
        )?;
    Ok(Some(crate::voice::VoiceConfig {
        url,
        api_url,
        api_key,
        api_secret,
    }))
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_owned())
}
