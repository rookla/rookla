//! Self-update for release builds.
//!
//! Release builds are compiled with the updater's public key and endpoint
//! (`ROOKLA_UPDATER_PUBKEY`, `ROOKLA_UPDATER_ENDPOINT`, set by the release
//! workflow). Other builds don't check for updates. The app asks the
//! endpoint for a newer version on start, once a day while running, and
//! when the user asks (dashboard button or tray menu). Updates are signed
//! with the matching private key, which the updater verifies before
//! installing. The user is asked before anything is downloaded. This runs
//! in Rust only: the web view has no updater permissions (it calls the
//! app's own `check_for_updates` command). The server is stopped cleanly
//! before the installer runs; database migrations run when it starts again.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_updater::UpdaterExt;

const PUBKEY: Option<&str> = option_env!("ROOKLA_UPDATER_PUBKEY");
const ENDPOINT: Option<&str> = option_env!("ROOKLA_UPDATER_ENDPOINT");

/// Dialog texts in English or German, following the system language.
struct Texts {
    title: &'static str,
    available: &'static str,
    install: &'static str,
    later: &'static str,
    failed: &'static str,
    up_to_date: &'static str,
    check_failed: &'static str,
}

fn texts() -> Texts {
    let german = sys_locale::get_locale().is_some_and(|l| l.to_lowercase().starts_with("de"));
    if german {
        Texts {
            title: "Rookla-Server-Update",
            available: "Die Rookla-Server-App {version} ist verfügbar (installiert: {current}). Jetzt herunterladen und neu starten? Der Server ist dabei kurz nicht erreichbar.",
            install: "Installieren",
            later: "Später",
            failed: "Das Update konnte nicht installiert werden: {error}",
            up_to_date: "Die Rookla-Server-App ist aktuell (Version {current}).",
            check_failed: "Die Suche nach Updates ist fehlgeschlagen: {error}",
        }
    } else {
        Texts {
            title: "Rookla server update",
            available:
                "Rookla server app {version} is available (installed: {current}). Download it and restart now? The server is briefly unavailable.",
            install: "Install",
            later: "Later",
            failed: "The update could not be installed: {error}",
            up_to_date: "The Rookla server app is up to date (version {current}).",
            check_failed: "Checking for updates failed: {error}",
        }
    }
}

/// Whether this build was configured for updates. Releases only offer them
/// for Windows; Linux packages are updated by hand.
pub fn enabled() -> bool {
    cfg!(windows)
        && PUBKEY.is_some_and(|k| !k.trim().is_empty())
        && ENDPOINT.is_some_and(|e| !e.trim().is_empty())
}

/// How often a running app looks for updates on its own.
const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// One check at a time, so a manual check can't open a second dialog.
static CHECKING: AtomicBool = AtomicBool::new(false);

/// The version the user answered "Later" to; automatic checks don't offer
/// it again, a manual check does.
static DECLINED: Mutex<Option<String>> = Mutex::new(None);

/// Result of a check the user asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// This build doesn't check for updates.
    Disabled,
    /// Another check is running (its dialog may be open).
    Busy,
    UpToDate,
    /// An update was offered; the user installed it or chose "Later".
    Offered,
}

/// Checks in the background on start and then once a day.
pub fn check_on_start<R: Runtime>(app: &AppHandle<R>) {
    if !enabled() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            if let Err(err) = check(&app, false).await {
                // Offline or the endpoint is unreachable: try again later.
                eprintln!("update check failed: {err}");
            }
            tokio::time::sleep(CHECK_EVERY).await;
        }
    });
}

/// A check the user asked for: also offers a version they postponed.
pub async fn check_now<R: Runtime>(app: &AppHandle<R>) -> Result<Outcome, String> {
    check(app, true).await.map_err(|e| e.to_string())
}

/// A check from the tray menu: answers with a dialog, as there is no page
/// to show the result on.
pub fn check_from_tray<R: Runtime>(app: &AppHandle<R>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let t = texts();
        let message = match check_now(&app).await {
            Ok(Outcome::UpToDate) => t.up_to_date.replace("{current}", env!("CARGO_PKG_VERSION")),
            Ok(_) => return,
            Err(err) => t.check_failed.replace("{error}", &err),
        };
        app.dialog()
            .message(message)
            .title(t.title)
            .kind(MessageDialogKind::Info)
            .blocking_show();
    });
}

type CheckResult = Result<Outcome, Box<dyn std::error::Error + Send + Sync>>;

async fn check<R: Runtime>(app: &AppHandle<R>, manual: bool) -> CheckResult {
    if !enabled() {
        return Ok(Outcome::Disabled);
    }
    if CHECKING.swap(true, Ordering::SeqCst) {
        return Ok(Outcome::Busy);
    }
    let result = check_and_offer(app, manual).await;
    CHECKING.store(false, Ordering::SeqCst);
    result
}

async fn check_and_offer<R: Runtime>(app: &AppHandle<R>, manual: bool) -> CheckResult {
    let (Some(pubkey), Some(endpoint)) = (PUBKEY, ENDPOINT) else {
        return Ok(Outcome::Disabled);
    };
    let updater = app
        .updater_builder()
        .pubkey(pubkey)
        .endpoints(vec![endpoint.parse()?])?
        .build()?;
    let Some(update) = updater.check().await? else {
        return Ok(Outcome::UpToDate);
    };
    let declined = DECLINED.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if !manual && declined.as_deref() == Some(update.version.as_str()) {
        return Ok(Outcome::Offered);
    }
    let t = texts();
    let question = t
        .available
        .replace("{version}", &update.version)
        .replace("{current}", &update.current_version);
    let yes = app
        .dialog()
        .message(question)
        .title(t.title)
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::OkCancelCustom(
            t.install.into(),
            t.later.into(),
        ))
        .blocking_show();
    if !yes {
        *DECLINED.lock().unwrap_or_else(|e| e.into_inner()) = Some(update.version.clone());
        return Ok(Outcome::Offered);
    }
    let failed = |err: &dyn std::fmt::Display| {
        app.dialog()
            .message(t.failed.replace("{error}", &err.to_string()))
            .title(t.title)
            .kind(MessageDialogKind::Error)
            .blocking_show();
    };
    // The user said yes and waits for something to happen.
    let bytes = match update.download(|_, _| {}, || {}).await {
        Ok(bytes) => bytes,
        Err(err) => {
            failed(&err);
            return Ok(Outcome::Offered);
        }
    };
    // Stop the database before the installer replaces the programs.
    app.state::<rookla_host::Host>().stop().await;
    // The installer is started from this process and so joins the job object
    // that kills our children when we exit, which Windows does right after
    // starting it: let it outlive us.
    rookla_host::process::untie_children_from_this_process();
    match update.install(bytes) {
        // Windows exits for the installer; elsewhere restart into the new version.
        Ok(()) => app.restart(),
        Err(err) => {
            rookla_host::process::tie_children_to_this_process();
            let _ = app.state::<rookla_host::Host>().start().await;
            failed(&err);
            Ok(Outcome::Offered)
        }
    }
}
