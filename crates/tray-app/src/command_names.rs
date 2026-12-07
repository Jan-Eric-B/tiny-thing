//! The names of the settings window's commands, the one list `build.rs` (which
//! includes this file) and the tests in `commands.rs` check the handler and
//! `capabilities/settings.json` against.

/// Only these commands are callable from a webview, and only where a
/// capability grants them.
pub const COMMANDS: &[&str] = &[
    "autostart",
    "check_updates",
    "save_diagnostics",
    "set_autostart",
    "set_check_updates",
    "settings",
    "set_device_settings",
    "preview_device_settings",
    "watch_status",
    "check_now",
    "install_now",
    "watch_self_update",
];
