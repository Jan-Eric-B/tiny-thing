//! Save diagnostics, as the settings window sees it: where the archive goes
//! (the user chooses in a save dialog) and what was saved. Free of Tauri, so it
//! is tested without a window or a dialog.

use serde::Serialize;
use std::io;
use std::path::PathBuf;
use tray_core::LogRequester;
use tray_core::diagnostics::{TrayLogs, save_diagnostics};

/// What Save diagnostics needs to do its job: where to ask the Device for its
/// logs and where the Tray app's own logs are (or why there are none).
#[derive(Debug)]
pub struct DiagnosticsSource {
    pub device: LogRequester,
    pub tray: TrayLogs,
}

/// What came of Save diagnostics, as the settings window shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SaveOutcome {
    /// The archive is at `path`. `problems` says what is missing from it, if
    /// anything (the Device could not be asked, the Tray app writes no log
    /// files, a file could not be read), each as a sentence; the README in the
    /// archive says the same.
    Saved { path: String, problems: Vec<String> },
    /// The user closed the save dialog; nothing was saved.
    Cancelled,
}

/// Saves the archive where the user chose (`picked`: the path from the save
/// dialog, `None` when they closed it). A closed dialog saves nothing and does
/// not even ask the Device. Otherwise the Device is asked for its logs (that
/// takes up to 5 seconds when it does not answer) and the archive is written
/// with them, or without them when they cannot be had.
pub async fn save(picked: Option<PathBuf>, source: &DiagnosticsSource) -> io::Result<SaveOutcome> {
    let Some(dest) = picked else {
        return Ok(SaveOutcome::Cancelled);
    };
    let report = save_diagnostics(&source.device, &source.tray, &dest).await?;
    Ok(SaveOutcome::Saved {
        path: dest.display().to_string(),
        problems: report.problems(),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use protocol::DeviceSettings;
    use test_support::TempFolder;
    use tray_core::Connection;

    /// A source whose connection never runs: the Device is never reachable.
    fn source_without_a_device(tray: TrayLogs) -> DiagnosticsSource {
        let connection = Connection::new(
            std::net::SocketAddr::from(([127, 0, 0, 1], 1)),
            DeviceSettings::default(),
        );
        DiagnosticsSource {
            device: connection.log_requester(),
            tray,
        }
    }

    #[tokio::test]
    async fn a_closed_dialog_saves_nothing() {
        let folder = TempFolder::new("save-diagnostics");
        let source = source_without_a_device(TrayLogs::Folder(folder.path().to_owned()));

        let outcome = save(None, &source).await.unwrap();

        assert_eq!(outcome, SaveOutcome::Cancelled);
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn a_chosen_path_gets_the_archive_and_says_what_is_missing() {
        let folder = TempFolder::new("save-diagnostics");
        let source = source_without_a_device(TrayLogs::Folder(folder.path().to_owned()));
        let dest = folder.path().join("out.zip");

        let outcome = save(Some(dest.clone()), &source).await.unwrap();

        let SaveOutcome::Saved { path, problems } = outcome else {
            panic!("not saved: {outcome:?}");
        };
        assert_eq!(path, dest.display().to_string());
        // No Device, and no log files in the folder yet.
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("not connected"))
        );
        assert!(dest.is_file());
    }

    #[tokio::test]
    async fn file_logging_being_off_is_in_the_outcome_so_the_window_can_show_it() {
        let folder = TempFolder::new("save-diagnostics");
        let source = source_without_a_device(TrayLogs::Unavailable(
            "cannot open the log folder: access denied".to_owned(),
        ));

        let outcome = save(Some(folder.path().join("out.zip")), &source)
            .await
            .unwrap();

        let SaveOutcome::Saved { problems, .. } = outcome else {
            panic!("not saved: {outcome:?}");
        };
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("access denied")),
            "{problems:?}"
        );
    }

    #[tokio::test]
    async fn a_path_that_cannot_be_written_is_an_error_not_a_saved_archive() {
        let folder = TempFolder::new("save-diagnostics");
        let source = source_without_a_device(TrayLogs::Folder(folder.path().to_owned()));
        let dest = folder.path().join("no-such-folder").join("out.zip");

        assert!(save(Some(dest), &source).await.is_err());
    }

    #[test]
    fn the_outcomes_have_the_shape_the_window_reads() {
        let json = |outcome: &SaveOutcome| serde_json::to_value(outcome).unwrap();

        assert_eq!(
            json(&SaveOutcome::Saved {
                path: "a.zip".to_owned(),
                problems: Vec::new()
            }),
            serde_json::json!({ "kind": "saved", "path": "a.zip", "problems": [] })
        );
        assert_eq!(
            json(&SaveOutcome::Saved {
                path: "a.zip".to_owned(),
                problems: vec!["The Device's logs are missing: no link.".to_owned()]
            }),
            serde_json::json!({
                "kind": "saved",
                "path": "a.zip",
                "problems": ["The Device's logs are missing: no link."]
            })
        );
        assert_eq!(
            json(&SaveOutcome::Cancelled),
            serde_json::json!({ "kind": "cancelled" })
        );
    }
}
