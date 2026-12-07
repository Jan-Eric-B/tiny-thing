//! The notification that announces first-setup guidance, through the Tauri
//! notification plugin (used from Rust only: the settings window gets no
//! permission for the plugin's commands). The words are
//! [`guidance_words::notification`].

use crate::guidance_words;
use tauri::AppHandle;
use tauri::async_runtime;
use tauri_plugin_notification::NotificationExt;
use tray_core::announce::Notifier;
use tray_core::guidance::GuidanceKind;

/// Shows the announcements as Windows notifications.
///
/// A program that is not installed can have its notifications suppressed;
/// the tooltip of the tray icon says the same ([`crate::connection_icon`]).
pub struct TauriNotifier {
    app: AppHandle,
}

impl TauriNotifier {
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }
}

impl Notifier for TauriNotifier {
    fn announce(&self, kind: GuidanceKind) {
        let (title, body) = guidance_words::notification(kind);
        let app = self.app.clone();
        // Showing talks to Windows; the announcing task goes on meanwhile.
        async_runtime::spawn_blocking(move || {
            if let Err(error) = app.notification().builder().title(title).body(body).show() {
                tracing::warn!(%error, "cannot show the notification");
            }
        });
    }
}
