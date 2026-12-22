//! Server configuration, read from environment variables.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use anyhow::{Context, Result};
use rookla_proto::user_id::{validate_localpart, validate_server_name};

use crate::ratelimit::{RateLimits, Rule};

/// Runtime configuration of a Rookla server.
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
    /// Who may create an account (`ROOKLA_REGISTRATION`).
    pub registration: rookla_proto::moderation::RegistrationMode,
    /// Usernames of local server operators (`ROOKLA_ADMINS`).
    pub admins: Vec<String>,
    /// Reverse proxy whose `X-Forwarded-For` header is trusted.
    pub trusted_proxy: Option<IpAddr>,
    /// Rate limits and abuse limits.
    pub limits: RateLimits,
    /// Federation policy (see `ROOKLA_FEDERATION*` variables).
    pub federation: crate::federation::FederationConfig,
    /// LiveKit deployment for voice channels; `None` disables voice.
    pub voice: Option<crate::voice::VoiceConfig>,
    /// Link previews fetched by this server for its users.
    pub previews: crate::previews::PreviewConfig,
    /// Where attachments and avatars are stored.
    pub storage: crate::storage::StorageConfig,
    /// Size and lifetime limits for uploads.
    pub uploads: UploadConfig,
    /// Closed reports are deleted this long after they were resolved
    /// (`ROOKLA_REPORT_RETENTION`, default `365d`; `off` keeps them).
    pub report_retention: Option<std::time::Duration>,
    /// Users of other servers who are in no guild and no DM here anymore
    /// are forgotten this long after (`ROOKLA_REMOTE_USER_RETENTION`,
    /// default `30d`; `off` keeps them).
    pub remote_user_retention: Option<std::time::Duration>,
    /// Push notifications for mobile devices (`ROOKLA_PUSH_*`).
    pub push: crate::push::PushConfig,
    /// Refuse encrypted MLS commits, which can't be checked
    /// (`ROOKLA_REQUIRE_SIGNED_COMMITS`, default `off`). Apps up to 0.1.7
    /// still send them.
    pub require_signed_commits: bool,
}

/// Default for [`Config::report_retention`].
pub const DEFAULT_REPORT_RETENTION: std::time::Duration =
    std::time::Duration::from_secs(365 * 24 * 60 * 60);

fn report_retention_from_env() -> Result<Option<std::time::Duration>> {
    match std::env::var("ROOKLA_REPORT_RETENTION") {
        Ok(v) if v.trim() == "off" => Ok(None),
        Ok(v) => Ok(Some(
            parse_duration(&v).context("invalid ROOKLA_REPORT_RETENTION")?,
        )),
        Err(_) => Ok(Some(DEFAULT_REPORT_RETENTION)),
    }
}

/// Default for [`Config::remote_user_retention`].
pub const DEFAULT_REMOTE_USER_RETENTION: std::time::Duration =
    std::time::Duration::from_secs(30 * 24 * 60 * 60);

fn remote_user_retention_from_env() -> Result<Option<std::time::Duration>> {
    match std::env::var("ROOKLA_REMOTE_USER_RETENTION") {
        Ok(v) if v.trim() == "off" => Ok(None),
        Ok(v) => Ok(Some(
            parse_duration(&v).context("invalid ROOKLA_REMOTE_USER_RETENTION")?,
        )),
        Err(_) => Ok(Some(DEFAULT_REMOTE_USER_RETENTION)),
    }
}

#[derive(Debug, Clone)]
pub struct UploadConfig {
    /// Largest attachment (`ROOKLA_UPLOAD_MAX_MB`, default 25).
    pub max_bytes: u64,
    /// Largest avatar (2 MiB).
    pub avatar_max_bytes: u64,
    /// Attachments are deleted after this long at the latest
    /// (`ROOKLA_ATTACHMENT_MAX_AGE`, e.g. `1d`; default: kept until deleted).
    pub max_age: Option<std::time::Duration>,
    /// Storage one user's attachments may use (`ROOKLA_UPLOAD_QUOTA_MB`,
    /// default 1024; `off` = unlimited).
    pub user_quota: Option<u64>,
    /// Storage all attachments together may use (`ROOKLA_STORAGE_QUOTA_GB`,
    /// default unlimited).
    pub total_quota: Option<u64>,
    /// Size of one user's end-to-end encryption key backup
    /// (`ROOKLA_BACKUP_QUOTA_MB`, default 256; `off` = unlimited).
    pub backup_quota: Option<u64>,
}

impl Default for UploadConfig {
    fn default() -> Self {
        Self {
            max_bytes: 25 * 1024 * 1024,
            avatar_max_bytes: 2 * 1024 * 1024,
            max_age: None,
            user_quota: Some(1024 * 1024 * 1024),
            total_quota: None,
            backup_quota: Some(256 * 1024 * 1024),
        }
    }
}

/// Parses durations like `90s`, `30m`, `12h`, `7d` (or plain seconds).
pub fn parse_duration(s: &str) -> Result<std::time::Duration> {
    let s = s.trim();
    let (number, unit) = match s.find(|c: char| !c.is_ascii_digit()) {
        Some(i) => (&s[..i], &s[i..]),
        None => (s, "s"),
    };
    let n: u64 = number.parse().context("expected a number")?;
    let secs = match unit {
        "s" => n,
        "m" => n * 60,
        "h" => n * 3600,
        "d" => n * 86_400,
        other => anyhow::bail!("unknown unit {other:?} (use s, m, h or d)"),
    };
    anyhow::ensure!(secs > 0, "duration must be positive");
    Ok(std::time::Duration::from_secs(secs))
}

/// `off` (or empty/0) = no quota, else a number of `unit`s.
fn parse_quota(v: &str, unit: u64) -> Result<Option<u64>> {
    let v = v.trim();
    if v.is_empty() || v == "off" {
        return Ok(None);
    }
    let n: u64 = v.parse().context("expected a number")?;
    Ok((n > 0).then(|| n.saturating_mul(unit)))
}

fn uploads_from_env() -> Result<UploadConfig> {
    let mut config = UploadConfig::default();
    if let Ok(v) = std::env::var("ROOKLA_UPLOAD_MAX_MB") {
        let mb: u64 = v
            .trim()
            .parse()
            .ok()
            .filter(|n| (1..=4096).contains(n))
            .context("ROOKLA_UPLOAD_MAX_MB must be 1-4096")?;
        config.max_bytes = mb * 1024 * 1024;
    }
    if let Ok(v) = std::env::var("ROOKLA_ATTACHMENT_MAX_AGE") {
        if !v.trim().is_empty() && v.trim() != "off" {
            config.max_age = Some(parse_duration(&v).context("invalid ROOKLA_ATTACHMENT_MAX_AGE")?);
        }
    }
    if let Ok(v) = std::env::var("ROOKLA_UPLOAD_QUOTA_MB") {
        config.user_quota = parse_quota(&v, 1024 * 1024)
            .context("ROOKLA_UPLOAD_QUOTA_MB must be a number of MB or off")?;
    }
    if let Ok(v) = std::env::var("ROOKLA_STORAGE_QUOTA_GB") {
        config.total_quota = parse_quota(&v, 1024 * 1024 * 1024)
            .context("ROOKLA_STORAGE_QUOTA_GB must be a number of GB or off")?;
    }
    if let Ok(v) = std::env::var("ROOKLA_BACKUP_QUOTA_MB") {
        config.backup_quota = parse_quota(&v, 1024 * 1024)
            .context("ROOKLA_BACKUP_QUOTA_MB must be a number of MB or off")?;
    }
    Ok(config)
}

impl Config {
    /// Loads the configuration from `ROOKLA_*` environment variables.
    ///
    /// | Variable              | Default                  |
    /// |-----------------------|--------------------------|
    /// | `ROOKLA_SERVER_NAME` | `localhost:8080`         |
    /// | `ROOKLA_BIND`        | `127.0.0.1:8080`         |
    /// | `ROOKLA_PUBLIC_URL`  | `http://<server_name>`   |
    /// | `ROOKLA_DATA_DIR`    | `./data`                 |
    /// | `DATABASE_URL`        | local dev database       |
    /// | `ROOKLA_WORKER_ID`   | `0`                      |
    /// | `ROOKLA_REGISTRATION`| `open`, `invite` or `closed` |
    /// | `ROOKLA_ADMINS`      | empty (comma separated usernames) |
    /// | `ROOKLA_TRUSTED_PROXY` | none (IP of a reverse proxy) |
    /// | `ROOKLA_RATE_LIMITS` | `on` or `off`            |
    /// | `ROOKLA_RATE_LIMIT_<KIND>` | `<count>/<seconds>`, kinds: AUTH, LOGIN, MESSAGES, INVITES, GUILDS, DMS, REPORTS, FEDERATION, GATEWAY |
    /// | `ROOKLA_RATE_LIMIT_VOICE` | voice join tokens per user |
    /// | `ROOKLA_MAX_GATEWAY_CONNECTIONS` | `10` per user |
    /// | `ROOKLA_LIVEKIT_URL` | none: voice disabled (`wss://` URL clients connect to) |
    /// | `ROOKLA_LIVEKIT_API_URL` | `ROOKLA_LIVEKIT_URL` with `http(s)://` |
    /// | `ROOKLA_LIVEKIT_API_KEY`, `ROOKLA_LIVEKIT_API_SECRET` | required with a URL |
    /// | `ROOKLA_LINK_PREVIEWS` | `on` or `off` |
    /// | `ROOKLA_STORAGE` | `local` (default) or `s3` |
    /// | `ROOKLA_STORAGE_PATH` | `<data_dir>/uploads` |
    /// | `ROOKLA_S3_BUCKET`, `ROOKLA_S3_REGION`, `ROOKLA_S3_ENDPOINT`, `ROOKLA_S3_ACCESS_KEY_ID`, `ROOKLA_S3_SECRET_ACCESS_KEY`, `ROOKLA_S3_PATH_STYLE` | for `s3` |
    /// | `ROOKLA_UPLOAD_MAX_MB` | `25` |
    /// | `ROOKLA_ATTACHMENT_MAX_AGE` | none (e.g. `1d`) |
    /// | `ROOKLA_UPLOAD_QUOTA_MB` | `1024` per user (`off`) |
    /// | `ROOKLA_STORAGE_QUOTA_GB` | none |
    /// | `ROOKLA_BACKUP_QUOTA_MB` | `256` per user (`off`) |
    /// | `ROOKLA_RATE_LIMIT_PREVIEWS` | link previews per user |
    /// | `ROOKLA_REPORT_RETENTION` | `365d` (`off` keeps closed reports) |
    /// | `ROOKLA_REMOTE_USER_RETENTION` | `30d` (`off` keeps users of other servers) |
    /// | `ROOKLA_PUSH_GATEWAY` | `off` (push gateway URL for FCM, e.g. `https://push.rookla.org`) |
    /// | `ROOKLA_PUSH_UNIFIEDPUSH` | `on` or `off` |
    pub fn from_env() -> Result<Self> {
        // Federation compares server names lowercased (origins, token
        // issuers, handles), so the own name must be lowercase as well.
        let server_name = env_or("ROOKLA_SERVER_NAME", "localhost:8080").to_ascii_lowercase();
        validate_server_name(&server_name)
            .with_context(|| format!("invalid ROOKLA_SERVER_NAME {server_name:?}"))?;

        let bind_addr = env_or("ROOKLA_BIND", "127.0.0.1:8080")
            .parse()
            .context("invalid ROOKLA_BIND")?;

        let public_url = std::env::var("ROOKLA_PUBLIC_URL")
            .unwrap_or_else(|_| format!("http://{server_name}"))
            .trim_end_matches('/')
            .to_owned();

        let data_dir = data_dir_from_env();

        let database_url = env_or(
            "DATABASE_URL",
            "postgres://rookla:rookla-dev-only@127.0.0.1:5432/rookla",
        );

        let worker_id = env_or("ROOKLA_WORKER_ID", "0")
            .parse::<u16>()
            .ok()
            .filter(|id| *id <= rookla_proto::id::MAX_WORKER_ID)
            .context("ROOKLA_WORKER_ID must be 0-1023")?;

        use rookla_proto::moderation::RegistrationMode;
        let registration = match env_or("ROOKLA_REGISTRATION", "open").as_str() {
            "open" => RegistrationMode::Open,
            "invite" => RegistrationMode::Invite,
            "closed" => RegistrationMode::Closed,
            other => {
                anyhow::bail!("ROOKLA_REGISTRATION must be open, invite or closed, got {other:?}")
            }
        };

        let admins = std::env::var("ROOKLA_ADMINS")
            .unwrap_or_default()
            .split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(|s| {
                validate_localpart(&s)
                    .map(|()| s.clone())
                    .with_context(|| format!("invalid username {s:?} in ROOKLA_ADMINS"))
            })
            .collect::<Result<Vec<_>>>()?;

        let trusted_proxy = match std::env::var("ROOKLA_TRUSTED_PROXY") {
            Ok(v) if !v.trim().is_empty() => {
                Some(v.trim().parse().context("invalid ROOKLA_TRUSTED_PROXY")?)
            }
            _ => None,
        };

        let require_signed_commits = match env_or("ROOKLA_REQUIRE_SIGNED_COMMITS", "off").as_str() {
            "on" => true,
            "off" => false,
            other => {
                anyhow::bail!("ROOKLA_REQUIRE_SIGNED_COMMITS must be on or off, got {other:?}")
            }
        };

        let limits = limits_from_env()?;
        let storage = crate::storage::StorageConfig::from_env(&data_dir)?;

        Ok(Self {
            server_name,
            bind_addr,
            public_url,
            data_dir,
            database_url,
            worker_id,
            registration,
            admins,
            trusted_proxy,
            limits,
            federation: crate::federation::FederationConfig::from_env()?,
            voice: voice_from_env()?,
            previews: crate::previews::PreviewConfig::from_env()?,
            storage,
            uploads: uploads_from_env()?,
            report_retention: report_retention_from_env()?,
            remote_user_retention: remote_user_retention_from_env()?,
            push: crate::push::PushConfig::from_env()?,
            require_signed_commits,
        })
    }
}

fn limits_from_env() -> Result<RateLimits> {
    let enabled = match env_or("ROOKLA_RATE_LIMITS", "on").as_str() {
        "on" => true,
        "off" => false,
        other => anyhow::bail!("ROOKLA_RATE_LIMITS must be on or off, got {other:?}"),
    };
    let mut limits = RateLimits {
        enabled,
        ..RateLimits::default()
    };
    let rule = |kind: &str, current: Rule| -> Result<Rule> {
        match std::env::var(format!("ROOKLA_RATE_LIMIT_{kind}")) {
            Ok(v) => v.parse().map_err(|e: String| anyhow::anyhow!(e)),
            Err(_) => Ok(current),
        }
    };
    limits.auth = rule("AUTH", limits.auth)?;
    limits.refresh = rule("REFRESH", limits.refresh)?;
    limits.login = rule("LOGIN", limits.login)?;
    limits.writes = rule("WRITES", limits.writes)?;
    limits.messages = rule("MESSAGES", limits.messages)?;
    limits.invites = rule("INVITES", limits.invites)?;
    limits.guilds = rule("GUILDS", limits.guilds)?;
    limits.dms = rule("DMS", limits.dms)?;
    limits.reports = rule("REPORTS", limits.reports)?;
    limits.federation = rule("FEDERATION", limits.federation)?;
    limits.gateway = rule("GATEWAY", limits.gateway)?;
    limits.voice = rule("VOICE", limits.voice)?;
    limits.keys = rule("KEYS", limits.keys)?;
    limits.previews = rule("PREVIEWS", limits.previews)?;
    limits.uploads = rule("UPLOADS", limits.uploads)?;
    if let Ok(v) = std::env::var("ROOKLA_MAX_GATEWAY_CONNECTIONS") {
        limits.gateway_connections = v
            .parse()
            .ok()
            .filter(|n| *n > 0)
            .context("ROOKLA_MAX_GATEWAY_CONNECTIONS must be a positive number")?;
    }
    Ok(limits)
}

fn voice_from_env() -> Result<Option<crate::voice::VoiceConfig>> {
    let url = match std::env::var("ROOKLA_LIVEKIT_URL") {
        Ok(v) if !v.trim().is_empty() => v.trim().trim_end_matches('/').to_owned(),
        _ => return Ok(None),
    };
    let api_url = match std::env::var("ROOKLA_LIVEKIT_API_URL") {
        Ok(v) if !v.trim().is_empty() => v.trim().trim_end_matches('/').to_owned(),
        _ => {
            if let Some(rest) = url.strip_prefix("wss://") {
                format!("https://{rest}")
            } else if let Some(rest) = url.strip_prefix("ws://") {
                format!("http://{rest}")
            } else {
                anyhow::bail!("ROOKLA_LIVEKIT_URL must start with ws:// or wss://");
            }
        }
    };
    let api_key = std::env::var("ROOKLA_LIVEKIT_API_KEY")
        .ok()
        .filter(|v| !v.is_empty())
        .context("ROOKLA_LIVEKIT_API_KEY is required with ROOKLA_LIVEKIT_URL")?;
    let api_secret = std::env::var("ROOKLA_LIVEKIT_API_SECRET")
        .ok()
        .filter(|v| v.len() >= 32)
        .context(
            "ROOKLA_LIVEKIT_API_SECRET (at least 32 characters) is required with ROOKLA_LIVEKIT_URL",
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

/// `ROOKLA_DATA_DIR`, default `./data`.
pub fn data_dir_from_env() -> PathBuf {
    PathBuf::from(env_or("ROOKLA_DATA_DIR", "./data"))
}
