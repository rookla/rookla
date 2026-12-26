//! Starts, watches and stops the whole instance.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Serialize;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::backup::{self, BackupInfo};
use crate::edge::{self, Edge, EdgeConfig, TlsSource, TlsStatus};
use crate::logs::Logs;
use crate::paths::{Binaries, Layout};
use crate::pg_upgrade;
use crate::postgres::{self, Postgres};
use crate::process::{self, command, Managed};
use crate::selftest::{self, Check};
use crate::settings::{Mode, Settings};
use crate::upnp::{self, Port, Protocol, UpnpStatus};

/// What the app shows.
#[derive(Debug, Clone, Serialize)]
pub struct Status {
    /// `not_configured`, `stopped`, `starting`, `running`, `stopping` or `error`.
    pub phase: &'static str,
    pub error: Option<String>,
    pub public_url: Option<String>,
    pub server_name: Option<String>,
    pub lan: bool,
    pub voice: bool,
    pub tls: TlsStatus,
    pub upnp: UpnpStatus,
    /// SHA-256 fingerprint of the self-signed certificate (LAN mode).
    pub fingerprint: Option<String>,
    /// Unix seconds.
    pub started_at: Option<i64>,
    /// Whether LiveKit is bundled.
    pub voice_available: bool,
}

struct Running {
    pg: Postgres,
    /// `None` while it is being (re)started or after that failed.
    server: Option<Managed>,
    /// Someone is starting the server right now.
    server_starting: bool,
    /// Since when `server` runs without answering: it wasn't ready in time.
    unready_since: Option<tokio::time::Instant>,
    livekit: Option<Managed>,
    _edge: Edge,
    tls: watch::Receiver<TlsStatus>,
    upnp: Option<Upnp>,
    tasks: Vec<JoinHandle<()>>,
    started_at: i64,
}

/// Port forwarding while the server runs.
struct Upnp {
    task: JoinHandle<()>,
    status: watch::Receiver<UpnpStatus>,
    /// What the router forwards for us; only that is removed again.
    mapped: Arc<Mutex<Vec<Port>>>,
    gateway: Option<std::net::IpAddr>,
}

#[derive(Default)]
struct Phase {
    name: &'static str,
    error: Option<String>,
}

#[derive(Clone)]
pub struct Host {
    layout: Layout,
    bins: Binaries,
    logs: Logs,
    phase: Arc<Mutex<Phase>>,
    running: Arc<tokio::sync::Mutex<Option<Running>>>,
    /// Serializes start/stop/restore.
    ops: Arc<tokio::sync::Mutex<()>>,
    /// One backup at a time.
    backing_up: Arc<tokio::sync::Mutex<()>>,
}

const SERVER_START_TIMEOUT: Duration = Duration::from_secs(120);
/// After this long a restarted server that still doesn't answer is replaced.
/// Generous: it may be working on a large database migration.
const UNREADY_LIMIT: Duration = Duration::from_secs(15 * 60);
/// How often the domain's IPv6 addresses are looked up again.
const IPV6_CHECK: Duration = Duration::from_secs(5 * 60);
/// How often the watchdog looks at the server and LiveKit, and every how
/// many rounds at the database (that starts a process).
const WATCH_INTERVAL: Duration = Duration::from_secs(3);
const DATABASE_ROUNDS: u32 = 10;

impl Host {
    pub fn new(layout: Layout, bins: Binaries) -> Self {
        process::tie_children_to_this_process();
        let logs = Logs::with_file(&layout.logs());
        Self {
            layout,
            bins,
            logs,
            phase: Arc::new(Mutex::new(Phase {
                name: "stopped",
                error: None,
            })),
            running: Arc::default(),
            ops: Arc::default(),
            backing_up: Arc::default(),
        }
    }

    pub fn logs(&self) -> &Logs {
        &self.logs
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    pub fn voice_available(&self) -> bool {
        self.bins.livekit.is_some()
    }

    pub fn settings(&self) -> Result<Option<Settings>> {
        Settings::load(&self.layout.settings())
    }

    fn set_phase(&self, name: &'static str, error: Option<String>) {
        let mut p = self.phase.lock().expect("phase lock");
        p.name = name;
        p.error = error;
    }

    /// Saves new settings; a running instance is restarted. One that is
    /// just starting does so first, so that the new settings apply.
    pub async fn configure(&self, mut settings: Settings) -> Result<()> {
        settings.validate()?;
        let _op = self.ops.lock().await;
        let first = self.settings()?.is_none();
        if first {
            self.adopt_cluster(&mut settings)?;
        }
        let was_running = self.running.lock().await.is_some();
        if was_running {
            self.stop_locked().await;
        }
        settings.save(&self.layout.settings())?;
        if first {
            let _ = std::fs::remove_file(self.layout.pg_password());
        }
        self.logs.push("host", "settings saved");
        if was_running {
            self.start_locked().await?;
        }
        Ok(())
    }

    /// Changes the stored settings without restarting anything.
    pub async fn update_settings(&self, change: impl FnOnce(&mut Settings)) -> Result<()> {
        let _op = self.ops.lock().await;
        let mut settings = self.settings()?.context("not set up")?;
        change(&mut settings);
        settings.save(&self.layout.settings())
    }

    pub async fn status(&self) -> Status {
        let settings = self.settings().ok().flatten();
        let (phase, error) = {
            let p = self.phase.lock().expect("phase lock");
            (p.name, p.error.clone())
        };
        let phase = if settings.is_none() && phase == "stopped" {
            "not_configured"
        } else {
            phase
        };
        let running = self.running.lock().await;
        let (tls, upnp, started_at) = match running.as_ref() {
            Some(r) => (
                r.tls.borrow().clone(),
                r.upnp
                    .as_ref()
                    .map_or_else(UpnpStatus::off, |u| u.status.borrow().clone()),
                Some(r.started_at),
            ),
            None => (TlsStatus::Pending, UpnpStatus::off(), None),
        };
        let lan = settings.as_ref().is_some_and(Settings::is_lan);
        Status {
            phase,
            error,
            public_url: settings.as_ref().map(Settings::public_url),
            server_name: settings.as_ref().map(Settings::server_name),
            lan,
            voice: settings
                .as_ref()
                .is_some_and(|s| s.voice_enabled(self.voice_available())),
            tls,
            upnp,
            fingerprint: if lan {
                edge::fingerprint(&self.layout.tls_dir())
            } else {
                None
            },
            started_at,
            voice_available: self.voice_available(),
        }
    }

    /// For an installation without settings: a cluster that exists was
    /// created by a first restore that didn't finish, so `settings` take
    /// its password, kept in [`Layout::pg_password`]. One without it (left
    /// by an older version) can't be opened and holds no installation; it
    /// is moved aside so a new one can be created.
    fn adopt_cluster(&self, settings: &mut Settings) -> Result<()> {
        let file = self.layout.pg_password();
        match std::fs::read_to_string(&file) {
            Ok(password) if !password.is_empty() => {
                settings.secrets.db_password = password;
                return Ok(());
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
        }
        let data = self.layout.pg_data();
        if data.join("PG_VERSION").exists() {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let aside = self.layout.root.join(format!("postgres-unused-{secs}"));
            crate::fsutil::rename(&data, &aside)
                .context("moving aside a database without a known password")?;
            self.logs.push(
                "host",
                format!(
                    "the database folder had no known password (an interrupted restore), moved it to {}",
                    aside.display()
                ),
            );
        }
        Ok(())
    }

    fn postgres(&self, settings: &Settings) -> Postgres {
        Postgres {
            bins: self.bins.clone(),
            data: self.layout.pg_data(),
            log_file: self.layout.logs().join("postgres.log"),
            port: settings.ports.postgres,
            password: settings.secrets.db_password.clone(),
        }
    }

    /// Starts everything. Errors are also kept in the status.
    pub async fn start(&self) -> Result<()> {
        let _op = self.ops.lock().await;
        self.start_locked().await
    }

    /// [`Self::start`] while holding `ops`.
    async fn start_locked(&self) -> Result<()> {
        if self.running.lock().await.is_some() {
            return Ok(());
        }
        self.set_phase("starting", None);
        match self.start_inner().await {
            Ok(running) => {
                *self.running.lock().await = Some(running);
                self.set_phase("running", None);
                self.logs.push("host", "Rookla is running");
                Ok(())
            }
            Err(e) => {
                let msg = format!("{e:#}");
                self.logs.push("host", format!("start failed: {msg}"));
                self.set_phase("error", Some(msg));
                Err(e)
            }
        }
    }

    async fn start_inner(&self) -> Result<Running> {
        let settings = self.settings()?.context("the server is not set up yet")?;
        settings.validate()?;
        self.bins.check()?;
        let run_dir = self.layout.run_dir();
        process::kill_stale(&run_dir, "server", "rookla-server", &self.logs).await;
        process::kill_stale(&run_dir, "livekit", "livekit-server", &self.logs).await;

        let pg = self.postgres(&settings);
        pg_upgrade::upgrade_if_needed(&pg, &self.logs).await?;
        pg.init_if_needed(&self.logs).await?;
        pg.start(&self.logs).await?;
        pg_upgrade::remove_leftovers(&pg, &self.logs);
        if let Err(e) = backup::recover(&self.layout, &pg, &self.logs).await {
            let _ = pg.stop(&self.logs).await;
            return Err(e);
        }
        let result = async {
            // Undoing a restore may have put the previous settings back.
            let settings = self.settings()?.context("the server is not set up yet")?;
            self.start_services(&settings, pg.clone()).await
        }
        .await;
        if result.is_err() {
            let _ = pg.stop(&self.logs).await;
        }
        result
    }

    async fn start_services(&self, settings: &Settings, pg: Postgres) -> Result<Running> {
        let voice = settings.voice_enabled(self.voice_available());
        let livekit = if voice {
            Some(self.spawn_livekit(settings)?)
        } else {
            None
        };
        let mut server = match self.spawn_server(settings, &pg) {
            Ok(s) => s,
            Err(e) => {
                if let Some(lk) = livekit {
                    lk.stop().await;
                }
                return Err(e);
            }
        };
        if let Err(e) = self.wait_for_server(settings, &mut server).await {
            server.stop().await;
            if let Some(lk) = livekit {
                lk.stop().await;
            }
            return Err(e);
        }

        let tls = match &settings.mode {
            Mode::Internet {
                domain,
                acme_email,
                acme_staging,
            } => TlsSource::Acme {
                domain: domain.clone(),
                email: acme_email.clone().filter(|e| !e.trim().is_empty()),
                staging: *acme_staging,
                cache_dir: self.layout.acme_cache(),
            },
            Mode::Lan { host } => TlsSource::SelfSigned {
                host: host.clone(),
                dir: self.layout.tls_dir(),
            },
        };
        let edge_config = EdgeConfig {
            https_port: settings.ports.https,
            server: SocketAddr::from(([127, 0, 0, 1], settings.ports.server)),
            livekit: voice.then(|| SocketAddr::from(([127, 0, 0, 1], settings.ports.livekit))),
            web_dir: self.bins.web.clone(),
            hsts: !settings.is_lan(),
        };
        let edge = match edge::start(edge_config, tls, self.logs.clone()).await {
            Ok(e) => e,
            Err(e) => {
                server.stop().await;
                if let Some(lk) = livekit {
                    lk.stop().await;
                }
                return Err(e);
            }
        };
        self.logs.push(
            "host",
            format!(
                "serving {} on port {}",
                settings.public_url(),
                settings.ports.https
            ),
        );

        let mut tasks = vec![self.spawn_watchdog(), self.spawn_backups()];
        let upnp = if settings.upnp && !settings.is_lan() {
            let mut ports = vec![Port {
                protocol: Protocol::Tcp,
                port: settings.ports.https,
            }];
            if voice {
                ports.push(Port {
                    protocol: Protocol::Tcp,
                    port: settings.ports.voice_tcp,
                });
                ports.push(Port {
                    protocol: Protocol::Udp,
                    port: settings.ports.voice_udp,
                });
            }
            let targets = ipv6_targets(settings.host()).await.unwrap_or_default();
            let (tx, rx) = watch::channel(targets);
            let domain = settings.host().to_owned();
            // Providers change the prefix, and the domain follows.
            tasks.push(tokio::spawn(async move {
                loop {
                    tokio::time::sleep(IPV6_CHECK).await;
                    if let Some(targets) = ipv6_targets(&domain).await {
                        tx.send_if_modified(|t| std::mem::replace(t, targets.clone()) != targets);
                    }
                }
            }));
            let gateway = settings.upnp_gateway;
            let mapped = Arc::default();
            let (task, status) =
                upnp::spawn(ports, gateway, rx, Arc::clone(&mapped), self.logs.clone());
            Some(Upnp {
                task,
                status,
                mapped,
                gateway,
            })
        } else {
            None
        };

        Ok(Running {
            pg,
            server: Some(server),
            server_starting: false,
            unready_since: None,
            livekit,
            tls: edge.tls.clone(),
            _edge: edge,
            upnp,
            tasks,
            started_at: time::OffsetDateTime::now_utc().unix_timestamp(),
        })
    }

    fn spawn_server(&self, settings: &Settings, pg: &Postgres) -> Result<Managed> {
        let cmd = self.server_command(settings, pg)?;
        Managed::spawn("server", cmd, &self.logs, &self.layout.run_dir())
    }

    /// `rookla-server` with the instance's configuration (environment).
    fn server_command(
        &self,
        settings: &Settings,
        pg: &Postgres,
    ) -> Result<tokio::process::Command> {
        let data = self.layout.server_data();
        std::fs::create_dir_all(&data)?;
        let mut cmd = command(&self.bins.server);
        cmd.env_clear();
        // Keep what Windows needs to run programs at all.
        for key in ["SYSTEMROOT", "SystemRoot", "WINDIR", "TEMP", "TMP", "PATH"] {
            if let Ok(v) = std::env::var(key) {
                cmd.env(key, v);
            }
        }
        cmd.env("RUST_LOG", "info")
            .env("NO_COLOR", "1")
            .env("ROOKLA_SERVER_NAME", settings.server_name())
            .env("ROOKLA_PUBLIC_URL", settings.public_url())
            .env(
                "ROOKLA_BIND",
                format!("127.0.0.1:{}", settings.ports.server),
            )
            .env("ROOKLA_DATA_DIR", &data)
            .env("DATABASE_URL", pg.url(postgres::DATABASE))
            .env(
                "ROOKLA_REGISTRATION",
                settings.effective_registration().as_env(),
            )
            // Operator rights only for the account the host created.
            .env(
                "ROOKLA_ADMINS",
                if settings.admin_ready() {
                    settings.admin.as_str()
                } else {
                    ""
                },
            )
            .env("ROOKLA_TRUSTED_PROXY", "127.0.0.1");
        cmd.env("ROOKLA_FEDERATION", settings.federation_mode().as_env())
            .env(
                "ROOKLA_FEDERATION_ALLOWLIST",
                settings.federation.allowlist.join(","),
            )
            .env(
                "ROOKLA_FEDERATION_BLOCKLIST",
                settings.federation.blocklist.join(","),
            );
        if settings.voice_enabled(self.voice_available()) {
            cmd.env(
                "ROOKLA_LIVEKIT_URL",
                format!("wss://{}", settings.authority()),
            )
            .env(
                "ROOKLA_LIVEKIT_API_URL",
                format!("http://127.0.0.1:{}", settings.ports.livekit),
            )
            .env("ROOKLA_LIVEKIT_API_KEY", &settings.secrets.livekit_key)
            .env(
                "ROOKLA_LIVEKIT_API_SECRET",
                &settings.secrets.livekit_secret,
            );
        }
        Ok(cmd)
    }

    /// Account recovery for an operator who can't log in: returns a
    /// single-use password reset link (24 h) for the local account
    /// `username`; `disable_2fa` also turns off two-factor authentication.
    /// Runs `rookla-server reset-password` while the server runs.
    pub async fn recover_account(&self, username: &str, disable_2fa: bool) -> Result<String> {
        let settings = self.settings()?.context("not set up")?;
        let pg = self
            .running
            .lock()
            .await
            .as_ref()
            .map(|r| r.pg.clone())
            .context("the server is not running")?;
        let mut cmd = self.server_command(&settings, &pg)?;
        cmd.arg("reset-password").arg(username.trim());
        if disable_2fa {
            cmd.arg("--disable-2fa");
        }
        let output = cmd.output().await.context("running rookla-server")?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !output.status.success() {
            let reason = stderr
                .lines()
                .rev()
                .find(|l| l.starts_with("Error:"))
                .unwrap_or("rookla-server failed")
                .trim_start_matches("Error:")
                .trim();
            anyhow::bail!("{reason}");
        }
        // The link is the last line; anything else on stdout isn't part of it.
        let stdout = String::from_utf8_lossy(&output.stdout);
        let link = stdout
            .lines()
            .map(str::trim)
            .rfind(|l| l.contains("?reset="))
            .context("rookla-server printed no reset link")?
            .to_owned();
        self.logs.push(
            "host",
            format!(
                "password reset link created for {}{}",
                username.trim(),
                if stderr.contains("two-factor authentication turned off") {
                    ", two-factor authentication turned off"
                } else {
                    ""
                }
            ),
        );
        Ok(link)
    }

    async fn wait_for_server(&self, settings: &Settings, server: &mut Managed) -> Result<()> {
        let client = health_client()?;
        let deadline = tokio::time::Instant::now() + SERVER_START_TIMEOUT;
        loop {
            if let Some(status) = server.exited() {
                let tail = self.logs.tail("server", 6).join(" / ");
                anyhow::bail!("the Rookla server stopped ({status}): {tail}");
            }
            // The one that answers must be the one just started: it ends if
            // another program has the port.
            if answers(&client, settings).await && server.exited().is_none() {
                return Ok(());
            }
            anyhow::ensure!(
                tokio::time::Instant::now() < deadline,
                "the Rookla server did not start in time"
            );
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }

    fn spawn_livekit(&self, settings: &Settings) -> Result<Managed> {
        let exe = self
            .bins
            .livekit
            .as_ref()
            .context("LiveKit is not bundled")?;
        let config = livekit_config(settings);
        crate::fsutil::write_private(&self.layout.livekit_config(), config.as_bytes())?;
        let mut cmd = command(exe);
        cmd.arg("--config").arg(self.layout.livekit_config());
        Managed::spawn("livekit", cmd, &self.logs, &self.layout.run_dir())
    }

    /// Restarts crashed children, and keeps trying when that fails.
    fn spawn_watchdog(&self) -> JoinHandle<()> {
        let host = self.clone();
        tokio::spawn(async move {
            let mut restarts: u32 = 0;
            let mut round: u32 = 0;
            loop {
                tokio::time::sleep(WATCH_INTERVAL).await;
                let Ok(Some(settings)) = host.settings() else {
                    continue;
                };
                round = round.wrapping_add(1);
                if round % DATABASE_ROUNDS == 0 {
                    host.watch_database().await;
                }
                host.watch_unready(&settings, &mut restarts).await;
                let mut guard = host.running.lock().await;
                // Not there yet while the instance is still starting.
                let Some(running) = guard.as_mut() else {
                    continue;
                };
                if let Some(lk) = running.livekit.as_mut() {
                    if let Some(status) = lk.exited() {
                        host.logs
                            .push("host", format!("LiveKit stopped ({status}), restarting"));
                        match host.spawn_livekit(&settings) {
                            Ok(new) => running.livekit = Some(new),
                            Err(e) => host
                                .logs
                                .push("host", format!("LiveKit restart failed: {e:#}")),
                        }
                    }
                }
                if running.server_starting {
                    continue;
                }
                let reason = match running.server.as_mut() {
                    Some(server) => match server.exited() {
                        Some(status) => format!("stopped ({status})"),
                        None => continue,
                    },
                    None => "isn't running".to_owned(),
                };
                restarts += 1;
                host.logs.push(
                    "host",
                    format!("the Rookla server {reason}, restarting ({restarts})"),
                );
                running.server = None;
                running.server_starting = true;
                let pg = running.pg.clone();
                drop(guard);
                tokio::time::sleep(restart_pause(restarts)).await;
                let mut unready_since = None;
                let started = match host.spawn_server(&settings, &pg) {
                    Ok(mut server) => {
                        match host.wait_for_server(&settings, &mut server).await {
                            Ok(()) => restarts = 0,
                            Err(e) => {
                                unready_since = Some(tokio::time::Instant::now());
                                host.logs.push("host", format!("restart: {e:#}"));
                            }
                        }
                        Some(server)
                    }
                    Err(e) => {
                        host.logs.push("host", format!("restart failed: {e:#}"));
                        None
                    }
                };
                match host.running.lock().await.as_mut() {
                    Some(r) => {
                        r.server = started;
                        r.server_starting = false;
                        r.unready_since = unready_since;
                    }
                    None => {
                        if let Some(server) = started {
                            server.stop().await;
                        }
                        return;
                    }
                }
            }
        })
    }

    /// Looks after a server that wasn't ready in time: once it answers all
    /// is well, and if it never does, it is stopped for the watchdog to
    /// start a new one.
    async fn watch_unready(&self, settings: &Settings, restarts: &mut u32) {
        let since = match self.running.lock().await.as_ref() {
            Some(r) if !r.server_starting => r.unready_since,
            _ => None,
        };
        let Some(since) = since else {
            return;
        };
        // Without holding the lock.
        let ready = match health_client() {
            Ok(client) => answers(&client, settings).await,
            Err(_) => false,
        };
        let mut guard = self.running.lock().await;
        // Restarted by somebody else meanwhile?
        let Some(running) = guard
            .as_mut()
            .filter(|r| !r.server_starting && r.unready_since == Some(since))
        else {
            return;
        };
        if ready {
            running.unready_since = None;
            *restarts = 0;
            self.logs.push("host", "the Rookla server is ready");
        } else if since.elapsed() >= UNREADY_LIMIT {
            running.unready_since = None;
            if let Some(server) = running.server.take() {
                self.logs
                    .push("host", "the Rookla server doesn't answer, stopping it");
                server.stop().await;
            }
        }
    }

    /// Starts the database again if it stopped; the server reconnects by
    /// itself.
    async fn watch_database(&self) {
        // Not while the instance is being stopped or restored.
        let Ok(_op) = self.ops.try_lock() else {
            return;
        };
        let Some(pg) = self.running.lock().await.as_ref().map(|r| r.pg.clone()) else {
            return;
        };
        if pg.is_running().await {
            return;
        }
        self.logs.push("host", "the database stopped, restarting");
        if let Err(e) = pg.start(&self.logs).await {
            self.logs
                .push("host", format!("database restart failed: {e:#}"));
        }
    }

    /// Daily automatic backups.
    fn spawn_backups(&self) -> JoinHandle<()> {
        let host = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(120)).await;
            loop {
                if let Ok(Some(settings)) = host.settings() {
                    let newest_auto = backup::list(&host.layout)
                        .into_iter()
                        .find(|b| b.automatic)
                        .map(|b| b.created);
                    let now = time::OffsetDateTime::now_utc().unix_timestamp();
                    let due = newest_auto.is_none_or(|t| now - t >= 24 * 3600);
                    if settings.backup.daily && due {
                        if let Err(e) = host.backup_inner(&settings, true).await {
                            host.logs
                                .push("host", format!("automatic backup failed: {e:#}"));
                        }
                        backup::prune(&host.layout, settings.backup.keep);
                    }
                }
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
        })
    }

    async fn backup_inner(&self, settings: &Settings, automatic: bool) -> Result<PathBuf> {
        let _one = self.backing_up.lock().await;
        let pg = {
            let running = self.running.lock().await;
            running
                .as_ref()
                .map(|r| r.pg.clone())
                .context("the server is not running")?
        };
        backup::create(&self.layout, &pg, settings, automatic, &self.logs).await
    }

    pub async fn backup_now(&self) -> Result<PathBuf> {
        let settings = self.settings()?.context("not set up")?;
        self.backup_inner(&settings, false).await
    }

    pub fn backups(&self) -> Vec<BackupInfo> {
        backup::list(&self.layout)
    }

    /// Restores a backup: stops the server, replaces database and data,
    /// starts again. If that fails, the previous data is back and a server
    /// that was running runs again.
    pub async fn restore(&self, archive: &Path) -> Result<()> {
        backup::manifest(archive)?;
        let _op = self.ops.lock().await;
        let was_running = self.running.lock().await.is_some();
        // Settings that can't be read don't stand in the way: they are set
        // aside, and only their database password is still needed.
        let (current, broken) = match self.settings() {
            Ok(current) => (current, None),
            Err(e) => {
                self.logs.push("host", format!("{e:#}"));
                let password = Settings::salvage_db_password(&self.layout.settings());
                (None, Some((self.set_aside_settings()?, password)))
            }
        };
        self.stop_locked().await;
        self.set_phase("starting", None);
        let result = async {
            // A fresh installation restores into a new cluster. Its
            // password is kept before the cluster is created: a retry
            // after an interruption (or after undoing the restore, which
            // removes the settings again) needs it to open the cluster.
            let fresh = current.is_none();
            let current = match current {
                Some(c) => c,
                None => {
                    let mut s = Settings::new(
                        Mode::Lan {
                            host: "localhost".into(),
                        },
                        "admin",
                    )?;
                    s.voice = false;
                    match &broken {
                        Some((_, Some(password))) => s.secrets.db_password = password.clone(),
                        _ => self.adopt_cluster(&mut s)?,
                    }
                    crate::fsutil::write_private(
                        &self.layout.pg_password(),
                        s.secrets.db_password.as_bytes(),
                    )
                    .context("keeping the database password")?;
                    s
                }
            };
            let pg = self.postgres(&current);
            pg_upgrade::upgrade_if_needed(&pg, &self.logs).await?;
            pg.init_if_needed(&self.logs).await?;
            pg.start(&self.logs).await?;
            pg_upgrade::remove_leftovers(&pg, &self.logs);
            if let Err(e) = backup::recover(&self.layout, &pg, &self.logs).await {
                let _ = pg.stop(&self.logs).await;
                return Err(e);
            }
            let restored = backup::restore(&self.layout, &pg, &current, archive, &self.logs).await;
            let _ = pg.stop(&self.logs).await;
            if fresh && restored.is_ok() {
                // The restored settings hold the password now.
                let _ = std::fs::remove_file(self.layout.pg_password());
            }
            restored
        }
        .await;
        self.set_phase("stopped", None);
        if let (Err(_), Some((aside, _))) = (&result, &broken) {
            // As it was, for a repair by hand.
            let _ = crate::fsutil::rename(aside, self.layout.settings());
        }
        match result {
            Ok(_) => self.start_locked().await,
            Err(e) => {
                let msg = format!("{e:#}");
                self.logs.push("host", format!("restore failed: {msg}"));
                self.set_phase("error", Some(msg));
                if was_running {
                    // Its own error, if any, is in the status.
                    let _ = self.start_locked().await;
                }
                Err(e)
            }
        }
    }

    /// Renames a settings file that can't be read.
    fn set_aside_settings(&self) -> Result<PathBuf> {
        let secs = time::OffsetDateTime::now_utc().unix_timestamp();
        let aside = self
            .layout
            .root
            .join(format!("settings-unreadable-{secs}.json"));
        crate::fsutil::rename(self.layout.settings(), &aside)
            .context("moving the unreadable settings aside")?;
        self.logs.push(
            "host",
            format!("moved the unreadable settings to {}", aside.display()),
        );
        Ok(aside)
    }

    pub async fn stop(&self) {
        let _op = self.ops.lock().await;
        self.stop_locked().await;
    }

    /// [`Self::stop`] while holding `ops`.
    async fn stop_locked(&self) {
        let Some(mut running) = self.running.lock().await.take() else {
            return;
        };
        self.set_phase("stopping", None);
        for task in running.tasks.drain(..) {
            task.abort();
        }
        if let Some(u) = running.upnp.take() {
            u.task.abort();
            let mapped = u.mapped.lock().expect("ports lock").clone();
            upnp::remove(&mapped, u.gateway).await;
        }
        drop(running._edge);
        if let Some(server) = running.server.take() {
            server.stop().await;
        }
        if let Some(lk) = running.livekit.take() {
            lk.stop().await;
        }
        if let Err(e) = running.pg.stop(&self.logs).await {
            self.logs
                .push("host", format!("stopping the database: {e:#}"));
        }
        self.set_phase("stopped", None);
        self.logs.push("host", "Rookla stopped");
    }

    pub async fn self_test(&self) -> Result<Vec<Check>> {
        let settings = self.settings()?.context("not set up")?;
        let status = self.status().await;
        Ok(selftest::run(&settings, &status.upnp, &status.tls).await)
    }

    /// Checks the way to the router step by step (see [`upnp::diagnose`]).
    pub async fn check_router(&self, gateway: Option<std::net::IpAddr>) -> Vec<Check> {
        upnp::diagnose(gateway).await
    }

    async fn db(&self) -> Result<sqlx::PgPool> {
        let running = self.running.lock().await;
        let pg = running
            .as_ref()
            .map(|r| r.pg.clone())
            .context("the server is not running")?;
        drop(running);
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect(&pg.url(postgres::DATABASE))
            .await
            .context("connecting to the database")
    }

    /// Creates a registration invite and returns its link.
    pub async fn create_invite(&self, max_uses: Option<i32>, days: Option<i32>) -> Result<String> {
        let settings = self.settings()?.context("not set up")?;
        let code = crate::random_token(16)?;
        let db = self.db().await?;
        sqlx::query(
            "INSERT INTO registration_invites (code, expires_at, max_uses)
             VALUES ($1, now() + make_interval(days => $2), $3)",
        )
        .bind(&code)
        .bind(days)
        .bind(max_uses)
        .execute(&db)
        .await?;
        db.close().await;
        Ok(format!("{}/?invite={code}", settings.public_url()))
    }

    /// Creates the operator account unless the host already did (setup
    /// wizard, `run --admin-password`). An existing account with the
    /// operator's name is refused (`username_taken`) rather than adopted.
    /// Afterwards the server restarts with the operator's rights and the
    /// configured registration mode.
    pub async fn ensure_admin(&self, password: &str) -> Result<(), AdminError> {
        let other = |e: anyhow::Error| AdminError::Other(format!("{e:#}"));
        let settings = self
            .settings()
            .map_err(other)?
            .ok_or_else(|| AdminError::Other("not set up".into()))?;
        if settings.admin_ready() {
            return Ok(());
        }
        self.create_admin(&settings, password).await?;
        let created = settings.admin.clone();
        self.update_settings(|s| s.admin_created = Some(created))
            .await
            .map_err(other)?;
        self.restart_server().await.map_err(other)
    }

    async fn create_admin(&self, settings: &Settings, password: &str) -> Result<(), AdminError> {
        let link = self
            .create_invite(Some(1), Some(1))
            .await
            .map_err(|e| AdminError::Other(format!("{e:#}")))?;
        let code = link.rsplit('=').next().unwrap_or_default().to_owned();
        let url = format!(
            "http://127.0.0.1:{}/api/v0/auth/register",
            settings.ports.server
        );
        let res = reqwest::Client::new()
            .post(url)
            .json(&serde_json::json!({
                "username": settings.admin,
                "password": password,
                "invite": code,
            }))
            .send()
            .await
            .map_err(|e| AdminError::Other(e.to_string()))?;
        if res.status().is_success() {
            self.logs.push(
                "host",
                format!("operator account {} created", settings.admin),
            );
            return Ok(());
        }
        let body: serde_json::Value = res.json().await.unwrap_or_default();
        Err(AdminError::Api(
            body["code"].as_str().unwrap_or("internal_error").to_owned(),
            body["message"].as_str().unwrap_or_default().to_owned(),
        ))
    }

    /// Restarts only `rookla-server` with the current settings (database,
    /// LiveKit and the edge keep running).
    async fn restart_server(&self) -> Result<()> {
        let _op = self.ops.lock().await;
        let settings = self.settings()?.context("not set up")?;
        let (old, pg) = loop {
            let mut running = self.running.lock().await;
            let r = running.as_mut().context("the server is not running")?;
            if !r.server_starting {
                r.server_starting = true;
                break (r.server.take(), r.pg.clone());
            }
            // The watchdog is at it; that ends after a while.
            drop(running);
            tokio::time::sleep(Duration::from_millis(300)).await;
        };
        if let Some(old) = old {
            old.stop().await;
        }
        let (server, ready) = match self.spawn_server(&settings, &pg) {
            Ok(mut server) => {
                let ready = self.wait_for_server(&settings, &mut server).await;
                (Some(server), ready)
            }
            Err(e) => (None, Err(e)),
        };
        // Hand it to the watchdog even when it isn't ready yet.
        match self.running.lock().await.as_mut() {
            Some(r) => {
                r.server = server;
                r.server_starting = false;
                r.unready_since = ready.is_err().then(tokio::time::Instant::now);
            }
            None => {
                if let Some(server) = server {
                    server.stop().await;
                }
            }
        }
        ready?;
        self.logs.push("host", "the Rookla server restarted");
        Ok(())
    }
}

#[derive(Debug)]
pub enum AdminError {
    /// An API error code (`username_taken`, `invalid_password`, ...).
    Api(String, String),
    Other(String),
}

impl std::fmt::Display for AdminError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Api(code, msg) => write!(f, "{code}: {msg}"),
            Self::Other(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for AdminError {}

fn health_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()?)
}

/// Whether this instance's server answers. Another program on its port
/// doesn't know the server name.
async fn answers(client: &reqwest::Client, settings: &Settings) -> bool {
    let url = format!(
        "http://127.0.0.1:{}/.well-known/rookla",
        settings.ports.server
    );
    let Ok(res) = client.get(url).send().await else {
        return false;
    };
    let ok = res.status().is_success();
    let body: serde_json::Value = res.json().await.unwrap_or_default();
    ok && body["server_name"]
        .as_str()
        .is_some_and(|name| name.eq_ignore_ascii_case(&settings.server_name()))
}

/// Pause before the `restarts`-th restart in a row.
fn restart_pause(restarts: u32) -> Duration {
    Duration::from_secs(u64::from(restarts.min(20)) * 3)
}

/// This computer's IPv6 addresses the domain points to (pinholes are
/// only opened for those). `None` if the domain couldn't be looked up.
async fn ipv6_targets(domain: &str) -> Option<Vec<std::net::Ipv6Addr>> {
    let local = upnp::global_ipv6();
    let Ok(Ok(addrs)) = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::lookup_host((domain, 443)),
    )
    .await
    else {
        return None;
    };
    let mut out: Vec<std::net::Ipv6Addr> = addrs
        .filter_map(|a| match a.ip() {
            std::net::IpAddr::V6(v6) if local.contains(&v6) => Some(v6),
            _ => None,
        })
        .collect();
    out.sort();
    out.dedup();
    Some(out)
}

/// LiveKit's configuration file.
pub fn livekit_config(settings: &Settings) -> String {
    let p = &settings.ports;
    let s = &settings.secrets;
    let node = match &settings.mode {
        // In the LAN the address others use; no STUN.
        Mode::Lan { host } => format!(
            "  use_external_ip: false\n  node_ip: {}\n",
            host.parse::<std::net::IpAddr>()
                .map(|ip| ip.to_string())
                .unwrap_or_else(|_| upnp::lan_ipv4()
                    .first()
                    .map(ToString::to_string)
                    .unwrap_or_default())
        ),
        // Find the public address via STUN.
        Mode::Internet { .. } => "  use_external_ip: true\n".to_owned(),
    };
    format!(
        "# Written by the Rookla server app; changes are overwritten.
port: {lk}
bind_addresses:
  - 127.0.0.1
rtc:
  tcp_port: {tcp}
  udp_port: {udp}
{node}keys:
  {key}: {secret}
logging:
  level: info
webhook:
  api_key: {key}
  urls:
    - http://127.0.0.1:{server}/api/v0/voice/webhook
",
        lk = p.livekit,
        tcp = p.voice_tcp,
        udp = p.voice_udp,
        key = s.livekit_key,
        secret = s.livekit_secret,
        server = p.server,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(name: &str) -> Host {
        let root = std::env::temp_dir().join(format!("rookla-host-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Host::new(Layout::new(&root), Binaries::in_dir(&root.join("bin")))
    }

    fn fresh_settings() -> Settings {
        Settings::new(
            Mode::Lan {
                host: "localhost".into(),
            },
            "admin",
        )
        .unwrap()
    }

    #[test]
    fn adopts_the_password_of_an_unfinished_first_restore() {
        let h = host("adopt");
        let cluster = h.layout.pg_data();
        std::fs::create_dir_all(&cluster).unwrap();
        std::fs::write(cluster.join("PG_VERSION"), "18").unwrap();
        std::fs::write(h.layout.pg_password(), "kept-password").unwrap();
        let mut s = fresh_settings();
        h.adopt_cluster(&mut s).unwrap();
        assert_eq!(s.secrets.db_password, "kept-password");
        assert!(cluster.join("PG_VERSION").exists());
    }

    #[test]
    fn moves_aside_a_cluster_without_a_known_password() {
        let h = host("cluster-aside");
        let cluster = h.layout.pg_data();
        std::fs::create_dir_all(&cluster).unwrap();
        std::fs::write(cluster.join("PG_VERSION"), "18").unwrap();
        let mut s = fresh_settings();
        let generated = s.secrets.db_password.clone();
        h.adopt_cluster(&mut s).unwrap();
        assert_eq!(s.secrets.db_password, generated);
        assert!(!cluster.exists());
        let aside = std::fs::read_dir(&h.layout.root)
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("postgres-unused-")
            });
        assert!(aside);
    }
}
