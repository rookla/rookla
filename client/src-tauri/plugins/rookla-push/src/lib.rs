//! Push notifications for the Rookla Android app.
//!
//! Everything happens in the Kotlin half (`android/`): registering with
//! Firebase Cloud Messaging or a UnifiedPush distributor, decrypting pushes
//! (RFC 8291) and showing notifications, also while the web view isn't
//! running. The web client calls the commands directly
//! (`plugin:rookla-push|…`) and registers the endpoint with its home server.
//! On other platforms the plugin does nothing.

use tauri::{
    plugin::{Builder, TauriPlugin},
    Runtime,
};

/// The plugin; add it with `tauri::Builder::plugin`.
pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("rookla-push")
        .setup(|_app, _api| {
            #[cfg(target_os = "android")]
            _api.register_android_plugin("org.rookla.push", "PushPlugin")?;
            Ok(())
        })
        .build()
}
