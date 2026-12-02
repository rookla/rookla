//! Desktop shell for the Rookla web client.
//!
//! The UI is the same React app as the web client. It talks to Rookla
//! servers directly over HTTPS/WebSocket. The only native capabilities are
//! the notification plugin, which backs the web `Notification` API, and
//! opening http(s) links in the system browser; no custom commands are
//! exposed to the web view. Release builds also update themselves (see
//! `update`), driven from Rust only.

mod update;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            update::check_on_start(app.handle());
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Rookla");
}
