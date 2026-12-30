//! Desktop and Android shell for the Rookla web client.
//!
//! The UI is the same React app as the web client. It talks to Rookla
//! servers directly over HTTPS/WebSocket. The only native capabilities are
//! the notification plugin, which backs the web `Notification` API, and
//! opening http(s) links in the system browser; no custom commands are
//! exposed to the web view. `rookla://invite/…` links open the app; the web
//! view decides what to do with them. Desktop release builds also update themselves
//! (see `update`), driven from Rust only. On Android the push plugin
//! (`plugins/rookla-push`) receives and shows push notifications.

#[cfg(desktop)]
use tauri::Manager;
#[cfg(any(target_os = "linux", all(windows, debug_assertions)))]
use tauri_plugin_deep_link::DeepLinkExt;

#[cfg(desktop)]
mod update;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();

    // Must come first. A second start (e.g. through a rookla:// link) hands
    // its link to the running app, which comes to the front.
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
    }));

    let builder = builder
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init());

    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            // Installers register rookla:// on Windows and macOS; an AppImage
            // and development builds have to do it themselves.
            #[cfg(any(target_os = "linux", all(windows, debug_assertions)))]
            if let Err(err) = app.deep_link().register_all() {
                eprintln!("could not register rookla:// links: {err}");
            }
            update::check_on_start(app.handle());
            Ok(())
        });

    #[cfg(target_os = "android")]
    let builder = builder.plugin(tauri_plugin_rookla_push::init());

    builder
        .run(tauri::generate_context!())
        .expect("error while running Rookla");
}
