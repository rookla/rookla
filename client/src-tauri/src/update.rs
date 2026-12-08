//! Self-update for release builds.
//!
//! Release builds are compiled with the updater's public key and endpoint
//! (`ROOKLA_UPDATER_PUBKEY`, `ROOKLA_UPDATER_ENDPOINT`, set by the release
//! workflow). Other builds don't check for updates. On start, and every few
//! hours while it runs, the app asks the endpoint for a newer version;
//! updates are signed with the matching private key, which the updater
//! verifies before installing. The user is
//! asked before anything is downloaded. This runs in Rust only: the web
//! view has no updater permissions.

use std::time::Duration;

use tauri::{AppHandle, Runtime};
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
}

fn texts() -> Texts {
    let german = sys_locale::get_locale().is_some_and(|l| l.to_lowercase().starts_with("de"));
    if german {
        Texts {
            title: "Rookla-Update",
            available: "Rookla {version} ist verfügbar (installiert: {current}). Jetzt herunterladen und neu starten?",
            install: "Installieren",
            later: "Später",
            failed: "Das Update konnte nicht installiert werden: {error}",
        }
    } else {
        Texts {
            title: "Rookla update",
            available:
                "Rookla {version} is available (installed: {current}). Download it and restart now?",
            install: "Install",
            later: "Later",
            failed: "The update could not be installed: {error}",
        }
    }
}

/// Whether this build was configured for updates.
pub fn enabled() -> bool {
    PUBKEY.is_some_and(|k| !k.trim().is_empty()) && ENDPOINT.is_some_and(|e| !e.trim().is_empty())
}

/// Time between checks while the app stays open.
const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// Time before the next attempt after a failed check (offline, endpoint down).
const RETRY: Duration = Duration::from_secs(30 * 60);

/// Checks for an update in the background and offers to install it, then
/// checks again periodically for as long as the app runs, so an app kept
/// open after an offline start still gets the offer. A version the user
/// postponed isn't offered again in this session.
pub fn check_on_start<R: Runtime>(app: &AppHandle<R>) {
    if !enabled() {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let mut postponed: Option<String> = None;
        loop {
            let wait = match tauri::async_runtime::block_on(check(&app, &mut postponed)) {
                Ok(()) => INTERVAL,
                Err(err) => {
                    eprintln!("update check failed: {err}");
                    RETRY
                }
            };
            std::thread::sleep(wait);
        }
    });
}

async fn check<R: Runtime>(
    app: &AppHandle<R>,
    postponed: &mut Option<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (Some(pubkey), Some(endpoint)) = (PUBKEY, ENDPOINT) else {
        return Ok(());
    };
    let updater = app
        .updater_builder()
        .pubkey(pubkey)
        .endpoints(vec![endpoint.parse()?])?
        .build()?;
    let Some(update) = updater.check().await? else {
        return Ok(());
    };
    if postponed.as_deref() == Some(update.version.as_str()) {
        return Ok(());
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
        *postponed = Some(update.version.clone());
        return Ok(());
    }
    match update.download_and_install(|_, _| {}, || {}).await {
        // Windows exits for the installer; elsewhere restart into the new version.
        Ok(()) => app.restart(),
        Err(err) => {
            app.dialog()
                .message(t.failed.replace("{error}", &err.to_string()))
                .title(t.title)
                .kind(MessageDialogKind::Error)
                .blocking_show();
            Ok(())
        }
    }
}
