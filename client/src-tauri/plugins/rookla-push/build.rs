// The commands are implemented in Kotlin (android/); Tauri forwards
// `plugin:rookla-push|<command>` to the Android plugin class.
const COMMANDS: &[&str] = &[
    "status",
    "register",
    "announced",
    "unregister",
    "current",
    "configure",
    "focus",
    "clear",
    "take_opened",
    // Events (`registration`, `opened`) go through plugin listeners.
    "register_listener",
    "remove_listener",
];

fn main() {
    tauri_plugin::Builder::new(COMMANDS)
        .android_path("android")
        .build();
}
