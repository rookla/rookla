//! The Rookla server app: a window with a setup wizard and a dashboard,
//! and a tray icon, around `rookla-host`, which runs the database, the
//! server, LiveKit and the HTTPS front.
//!
//! The web view only calls the commands below. Opening links, folders and
//! file dialogs and installing updates happen in Rust; no plugin is
//! exposed to the web view.

mod update;

use std::path::PathBuf;

use rookla_host::backup::BackupInfo;
use rookla_host::logs::LogLine;
use rookla_host::selftest::Check;
use rookla_host::settings::{parse_server_list, FederationMode, Mode, Registration, Settings};
use rookla_host::{Binaries, Host, Layout, Status};
use serde::{Deserialize, Serialize};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, RunEvent, State, WindowEvent};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

/// Started by Windows at login: no window, just the tray.
const MINIMIZED_ARG: &str = "--minimized";

/// An error for the UI: `code` is translated (`errors.<code>`).
#[derive(Debug, Serialize)]
struct CmdError {
    code: String,
    message: String,
}

impl CmdError {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
        }
    }
}

impl From<anyhow::Error> for CmdError {
    fn from(e: anyhow::Error) -> Self {
        Self::new("failed", format!("{e:#}"))
    }
}

type CmdResult<T> = Result<T, CmdError>;

/// The settings the UI may see and change (no secrets).
#[derive(Debug, Serialize)]
struct SettingsView {
    mode: &'static str,
    domain: Option<String>,
    acme_email: Option<String>,
    lan_host: Option<String>,
    admin: String,
    registration: Registration,
    federation: FederationMode,
    federation_allowlist: Vec<String>,
    federation_blocklist: Vec<String>,
    voice: bool,
    upnp: bool,
    /// Router address entered by the operator.
    upnp_gateway: Option<String>,
    https_port: u16,
    backup_daily: bool,
    backup_keep: u32,
    /// Ports to forward manually, like `443/tcp, 7881/tcp, 7882/udp`.
    forward_ports: String,
    setup_done: bool,
}

impl From<&Settings> for SettingsView {
    fn from(s: &Settings) -> Self {
        let (mode, domain, acme_email, lan_host) = match &s.mode {
            Mode::Internet {
                domain, acme_email, ..
            } => ("internet", Some(domain.clone()), acme_email.clone(), None),
            Mode::Lan { host } => ("lan", None, None, Some(host.clone())),
        };
        Self {
            mode,
            domain,
            acme_email,
            lan_host,
            admin: s.admin.clone(),
            registration: s.registration,
            federation: s.federation_mode(),
            federation_allowlist: s.federation.allowlist.clone(),
            federation_blocklist: s.federation.blocklist.clone(),
            voice: s.voice,
            upnp: s.upnp,
            upnp_gateway: s.upnp_gateway.map(|ip| ip.to_string()),
            https_port: s.ports.https,
            backup_daily: s.backup.daily,
            backup_keep: s.backup.keep,
            forward_ports: rookla_host::selftest::forwarded_ports(s),
            setup_done: s.setup_done,
        }
    }
}

#[derive(Debug, Serialize)]
struct AppInfo {
    settings: Option<SettingsView>,
    status: Status,
    /// Private IPv4 addresses of this computer (LAN mode suggestions).
    lan_addresses: Vec<String>,
    autostart: bool,
    version: &'static str,
    /// Whether this build checks for updates (release builds).
    updates: bool,
    data_dir: String,
}

#[tauri::command]
async fn info(app: AppHandle, host: State<'_, Host>) -> CmdResult<AppInfo> {
    let settings = host.settings()?;
    Ok(AppInfo {
        settings: settings.as_ref().map(SettingsView::from),
        status: host.status().await,
        lan_addresses: rookla_host::upnp::lan_ipv4()
            .into_iter()
            .map(|a| a.to_string())
            .collect(),
        autostart: app.autolaunch().is_enabled().unwrap_or(false),
        version: env!("CARGO_PKG_VERSION"),
        updates: update::enabled(),
        data_dir: host.layout().root.display().to_string(),
    })
}

/// Looks for an update now; an available one is offered in a dialog.
#[tauri::command]
async fn check_for_updates(app: AppHandle) -> CmdResult<update::Outcome> {
    update::check_now(&app)
        .await
        .map_err(|e| CmdError::new("update_check_failed", e))
}

#[derive(Debug, Deserialize)]
struct SetupRequest {
    /// `internet` or `lan`.
    mode: String,
    domain: Option<String>,
    acme_email: Option<String>,
    lan_host: Option<String>,
    https_port: Option<u16>,
    admin: String,
    password: String,
    registration: Registration,
    /// Internet mode only; defaults to open.
    #[serde(default)]
    federation: FederationMode,
    voice: bool,
}

/// First setup: saves the settings, starts everything and creates the
/// operator account.
#[tauri::command]
async fn setup(app: AppHandle, host: State<'_, Host>, req: SetupRequest) -> CmdResult<()> {
    let mode = match req.mode.as_str() {
        "internet" => Mode::Internet {
            domain: req
                .domain
                .unwrap_or_default()
                .trim()
                .trim_end_matches('.')
                .to_lowercase(),
            acme_email: req.acme_email.filter(|e| !e.trim().is_empty()),
            acme_staging: false,
        },
        "lan" => Mode::Lan {
            host: req.lan_host.unwrap_or_default().trim().to_owned(),
        },
        other => return Err(CmdError::new("failed", format!("unknown mode {other}"))),
    };
    if req.password.chars().count() < 8 {
        return Err(CmdError::new("invalid_password", ""));
    }
    let admin = req.admin.trim().to_lowercase();
    // Keep generated secrets if the wizard runs again after a failure.
    let mut settings = match host.settings()? {
        Some(mut old) => {
            old.mode = mode;
            old.admin = admin;
            old
        }
        None => Settings::new(mode, &admin)?,
    };
    settings.registration = req.registration;
    settings.federation.mode = req.federation;
    settings.voice = req.voice;
    settings.upnp = !settings.is_lan();
    if let Some(port) = req.https_port {
        settings.ports.https = port;
    }
    if let Err(e) = settings.validate() {
        return Err(CmdError::new("invalid_settings", format!("{e:#}")));
    }
    host.configure(settings).await?;
    host.start()
        .await
        .map_err(|e| CmdError::new("start_failed", format!("{e:#}")))?;
    if let Err(e) = host.ensure_admin(&req.password).await {
        return Err(match e {
            rookla_host::host::AdminError::Api(code, msg) => CmdError::new(&code, msg),
            rookla_host::host::AdminError::Other(msg) => CmdError::new("failed", msg),
        });
    }
    if let Some(mut settings) = host.settings()? {
        settings.setup_done = true;
        settings.save(&host.layout().settings())?;
    }
    // Start with Windows by default: a server should stay up.
    let _ = app.autolaunch().enable();
    update_tray(&app).await;
    Ok(())
}

#[tauri::command]
async fn start(app: AppHandle, host: State<'_, Host>) -> CmdResult<()> {
    let result = host.start().await;
    update_tray(&app).await;
    Ok(result?)
}

#[tauri::command]
async fn stop(app: AppHandle, host: State<'_, Host>) -> CmdResult<()> {
    host.stop().await;
    update_tray(&app).await;
    Ok(())
}

#[tauri::command]
async fn self_test(host: State<'_, Host>) -> CmdResult<Vec<Check>> {
    Ok(host.self_test().await?)
}

/// Parses an optional router address (empty = automatic).
fn parse_gateway(gateway: Option<String>) -> CmdResult<Option<std::net::IpAddr>> {
    match gateway.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(g) => g
            .parse()
            .map(Some)
            .map_err(|_| CmdError::new("invalid_gateway", g)),
    }
}

/// Checks the way to the router step by step.
#[tauri::command]
async fn check_router(host: State<'_, Host>, gateway: Option<String>) -> CmdResult<Vec<Check>> {
    let gateway = parse_gateway(gateway)?;
    Ok(host.check_router(gateway).await)
}

#[tauri::command]
async fn create_invite(
    host: State<'_, Host>,
    max_uses: Option<i32>,
    days: Option<i32>,
) -> CmdResult<String> {
    let max_uses = max_uses.filter(|n| (1..=10_000).contains(n));
    let days = days.filter(|d| (1..=365).contains(d));
    Ok(host.create_invite(max_uses, days).await?)
}

#[tauri::command]
async fn recover_account(
    host: State<'_, Host>,
    username: String,
    disable_two_factor: bool,
) -> CmdResult<String> {
    host.recover_account(&username, disable_two_factor)
        .await
        .map_err(|e| match format!("{e:#}") {
            m if m.starts_with("no local account") => CmdError::new("unknown_user", m),
            _ => e.into(),
        })
}

#[derive(Debug, Deserialize)]
struct SettingsUpdate {
    registration: Registration,
    federation: FederationMode,
    /// Server names separated by commas, spaces or line breaks.
    federation_allowlist: String,
    federation_blocklist: String,
    voice: bool,
    upnp: bool,
    upnp_gateway: Option<String>,
    backup_daily: bool,
    backup_keep: u32,
    acme_email: Option<String>,
}

/// Changes settings; a running server restarts.
#[tauri::command]
async fn update_settings(host: State<'_, Host>, update: SettingsUpdate) -> CmdResult<()> {
    let mut settings = host
        .settings()?
        .ok_or_else(|| CmdError::new("failed", "not set up"))?;
    settings.registration = update.registration;
    if !settings.is_lan() {
        settings.federation.mode = update.federation;
        settings.federation.allowlist = parse_server_list(&update.federation_allowlist)
            .map_err(|e| CmdError::new("invalid_server_list", format!("{e:#}")))?;
        settings.federation.blocklist = parse_server_list(&update.federation_blocklist)
            .map_err(|e| CmdError::new("invalid_server_list", format!("{e:#}")))?;
    }
    settings.voice = update.voice;
    settings.upnp = update.upnp && !settings.is_lan();
    settings.upnp_gateway = parse_gateway(update.upnp_gateway)?;
    settings.backup.daily = update.backup_daily;
    settings.backup.keep = update.backup_keep.clamp(1, 100);
    if let Mode::Internet { acme_email, .. } = &mut settings.mode {
        *acme_email = update.acme_email.filter(|e| !e.trim().is_empty());
    }
    host.configure(settings).await?;
    Ok(())
}

#[tauri::command]
fn set_autostart(app: AppHandle, enabled: bool) -> CmdResult<()> {
    let launcher = app.autolaunch();
    let result = if enabled {
        launcher.enable()
    } else {
        launcher.disable()
    };
    result.map_err(|e| CmdError::new("failed", e.to_string()))
}

#[tauri::command]
fn backups(host: State<'_, Host>) -> Vec<BackupInfo> {
    host.backups()
}

#[tauri::command]
async fn backup_now(host: State<'_, Host>) -> CmdResult<String> {
    Ok(host.backup_now().await?.display().to_string())
}

/// Asks for a backup file and restores it. Returns false if cancelled.
#[tauri::command]
async fn restore_backup(
    app: AppHandle,
    host: State<'_, Host>,
    path: Option<String>,
) -> CmdResult<bool> {
    let path: PathBuf = match path {
        Some(p) => PathBuf::from(p),
        None => {
            let picked = app
                .dialog()
                .file()
                .add_filter("Rookla backup", &["tar"])
                .set_directory(host.layout().backups())
                .blocking_pick_file();
            match picked.and_then(|f| f.into_path().ok()) {
                Some(p) => p,
                None => return Ok(false),
            }
        }
    };
    rookla_host::backup::manifest(&path)
        .map_err(|e| CmdError::new("invalid_backup", format!("{e:#}")))?;
    host.restore(&path).await?;
    update_tray(&app).await;
    Ok(true)
}

#[tauri::command]
fn open_backups_folder(app: AppHandle, host: State<'_, Host>) -> CmdResult<()> {
    let dir = host.layout().backups();
    let _ = std::fs::create_dir_all(&dir);
    app.opener()
        .open_path(dir.display().to_string(), None::<&str>)
        .map_err(|e| CmdError::new("failed", e.to_string()))
}

#[tauri::command]
fn open_logs_folder(app: AppHandle, host: State<'_, Host>) -> CmdResult<()> {
    app.opener()
        .open_path(host.layout().logs().display().to_string(), None::<&str>)
        .map_err(|e| CmdError::new("failed", e.to_string()))
}

/// Opens the web client (or another https link) in the browser.
#[tauri::command]
fn open_url(app: AppHandle, url: String) -> CmdResult<()> {
    if !url.starts_with("https://") {
        return Err(CmdError::new("failed", "only https links"));
    }
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| CmdError::new("failed", e.to_string()))
}

#[tauri::command]
fn logs(host: State<'_, Host>, since: u64) -> Vec<LogLine> {
    host.logs().since(since)
}

/// Stops the server and quits the app.
#[tauri::command]
async fn quit(app: AppHandle) {
    shutdown_and_exit(app).await;
}

async fn shutdown_and_exit(app: AppHandle) {
    let host = app.state::<Host>().inner().clone();
    host.stop().await;
    app.exit(0);
}

fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

struct TrayItems {
    status: MenuItem<tauri::Wry>,
    open_web: MenuItem<tauri::Wry>,
}

struct TrayTexts {
    open: &'static str,
    open_web: &'static str,
    check_updates: &'static str,
    quit: &'static str,
    running: &'static str,
    stopped: &'static str,
    starting: &'static str,
    error: &'static str,
    tooltip: &'static str,
}

fn tray_texts() -> TrayTexts {
    let german = sys_locale::get_locale().is_some_and(|l| l.to_lowercase().starts_with("de"));
    if german {
        TrayTexts {
            open: "Server-App öffnen",
            open_web: "Rookla im Browser öffnen",
            check_updates: "Nach Updates suchen",
            quit: "Server beenden und schließen",
            running: "Server läuft",
            stopped: "Server gestoppt",
            starting: "Server startet…",
            error: "Server-Fehler",
            tooltip: "Rookla-Server",
        }
    } else {
        TrayTexts {
            open: "Open server app",
            open_web: "Open Rookla in the browser",
            check_updates: "Check for updates",
            quit: "Stop server and quit",
            running: "Server running",
            stopped: "Server stopped",
            starting: "Server starting…",
            error: "Server error",
            tooltip: "Rookla server",
        }
    }
}

/// Shows the current state in the tray menu.
async fn update_tray(app: &AppHandle) {
    let host = app.state::<Host>().inner().clone();
    let status = host.status().await;
    let t = tray_texts();
    let text = match status.phase {
        "running" => t.running,
        "starting" => t.starting,
        "error" => t.error,
        _ => t.stopped,
    };
    if let Some(items) = app.try_state::<TrayItems>() {
        let _ = items.status.set_text(text);
        let _ = items.open_web.set_enabled(status.phase == "running");
    }
    if let Some(tray) = app.tray_by_id("main") {
        let _ = tray.set_tooltip(Some(format!("{} – {text}", t.tooltip)));
    }
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let t = tray_texts();
    let status = MenuItem::with_id(app, "status", t.stopped, false, None::<&str>)?;
    let open = MenuItem::with_id(app, "open", t.open, true, None::<&str>)?;
    let open_web = MenuItem::with_id(app, "open_web", t.open_web, false, None::<&str>)?;
    let check_updates =
        MenuItem::with_id(app, "check_updates", t.check_updates, true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", t.quit, true, None::<&str>)?;
    let menu = if update::enabled() {
        Menu::with_items(app, &[&status, &open, &open_web, &check_updates, &quit])?
    } else {
        Menu::with_items(app, &[&status, &open, &open_web, &quit])?
    };
    app.manage(TrayItems { status, open_web });
    let mut builder = TrayIconBuilder::with_id("main")
        .tooltip(t.tooltip)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_window(app),
            "open_web" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    let url = app.state::<Host>().status().await.public_url;
                    if let Some(url) = url {
                        let _ = app.opener().open_url(url, None::<&str>);
                    }
                });
            }
            "check_updates" => update::check_from_tray(app),
            "quit" => {
                let app = app.clone();
                tauri::async_runtime::spawn(shutdown_and_exit(app));
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

/// Where the bundled programs are: next to the app when installed, the
/// `sidecars` folder of the source tree in development.
fn sidecars_dir(app: &AppHandle) -> PathBuf {
    let bundled = app
        .path()
        .resource_dir()
        .map(|d| d.join("sidecars"))
        .ok()
        .filter(|d| d.join("web").exists());
    bundled.unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("sidecars"))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_window(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![MINIMIZED_ARG]),
        ))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            info,
            setup,
            start,
            stop,
            self_test,
            check_router,
            create_invite,
            recover_account,
            update_settings,
            check_for_updates,
            set_autostart,
            backups,
            backup_now,
            restore_backup,
            open_backups_folder,
            open_logs_folder,
            open_url,
            logs,
            quit,
        ])
        .setup(|app| {
            let data = app.path().app_local_data_dir()?;
            let host = Host::new(
                Layout::new(data),
                Binaries::in_dir(&sidecars_dir(app.handle())),
            );
            app.manage(host.clone());
            build_tray(app.handle())?;

            let minimized = std::env::args().any(|a| a == MINIMIZED_ARG);
            if !minimized {
                show_window(app.handle());
            }
            // Start the server right away if it is set up.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                if matches!(host.settings(), Ok(Some(s)) if s.setup_done) {
                    let _ = host.start().await;
                }
                update_tray(&handle).await;
                // Keep the tray text current (crashes, restarts).
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    update_tray(&handle).await;
                }
            });
            update::check_on_start(app.handle());
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window keeps the server running in the tray.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building the Rookla server app");

    app.run(|app, event| {
        if let RunEvent::ExitRequested { api, code, .. } = event {
            // Exits not started by us (e.g. Windows logging off): stop the
            // database cleanly first.
            if code.is_none() {
                api.prevent_exit();
                tauri::async_runtime::spawn(shutdown_and_exit(app.clone()));
            }
        }
    });
}
