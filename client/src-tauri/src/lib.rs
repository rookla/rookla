//! Desktop shell for the Rookla web client.
//!
//! The UI is the same React app as the web client. It talks to Rookla
//! servers directly over HTTPS/WebSocket; no Tauri commands are exposed to
//! the web view, which keeps the native attack surface minimal.

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("error while running Rookla");
}
