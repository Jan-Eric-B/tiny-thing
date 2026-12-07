//! The notification that announces first-setup guidance, through the Tauri
//! notification plugin (used from Rust only: the settings window gets no
//! permission for the plugin's commands). The words are here, not in the Tray
//! core: it only says which kind of guidance to announce.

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
        let (title, body) = words(kind);
        let app = self.app.clone();
        // Showing talks to Windows; the announcing task goes on meanwhile.
        async_runtime::spawn_blocking(move || {
            if let Err(error) = app.notification().builder().title(title).body(body).show() {
                tracing::warn!(%error, "cannot show the notification");
            }
        });
    }
}

/// The notification of a kind of guidance. Short: the settings window and the
/// tooltip carry the details.
fn words(kind: GuidanceKind) -> (&'static str, &'static str) {
    match kind {
        GuidanceKind::EnterRecoveryMode => (
            "Car Thing found",
            "It runs other firmware. Open TinyThing settings to see how to put it into recovery mode.",
        ),
        GuidanceKind::Flash => (
            "Car Thing in recovery mode",
            "Open TinyThing settings to see how to flash it.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_has_words_of_its_own() {
        let recovery = words(GuidanceKind::EnterRecoveryMode);
        let flash = words(GuidanceKind::Flash);
        assert_ne!(recovery.0, flash.0);
        assert_ne!(recovery.1, flash.1);
    }

    #[test]
    fn the_words_say_what_is_found_and_where_to_go_in_the_glossary_terms() {
        let (title, body) = words(GuidanceKind::EnterRecoveryMode);
        assert_eq!(title, "Car Thing found");
        assert!(body.contains("recovery mode"), "{body}");
        let (title, body) = words(GuidanceKind::Flash);
        assert_eq!(title, "Car Thing in recovery mode");
        assert!(body.contains("flash"), "{body}");
        for text in [title, body] {
            let text = text.to_lowercase();
            for avoided in ["usb mode", "burn mode", "maskrom"] {
                assert!(!text.contains(avoided), "{text}");
            }
        }
    }
}
