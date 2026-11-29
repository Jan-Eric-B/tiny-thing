//! Where the Tray app's logs go.
//!
//! Into rolling files in the app's log folder, level info, at most 5 files of
//! 2 MB (`tray_core::log_files`): a release build has no console, so without
//! the files its logs would be lost. The files' level is fixed: `RUST_LOG`
//! does not raise it, so what is only for a developer's terminal (below) never
//! ends up in a file, and so never in the Diagnostics archive a user sends.
//!
//! A dev build also logs to the terminal and shows every protocol message there
//! (`protocol` at debug, readable, titles included; a release build has no such
//! code).

use std::path::Path;
use tracing::Subscriber;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::fmt::layer;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};
use tray_core::diagnostics::TrayLogs;
use tray_core::log_files::RollingLog;

/// The level of the log files.
const FILE_LEVEL: LevelFilter = LevelFilter::INFO;

/// What a dev build shows in the terminal, unless `RUST_LOG` says otherwise:
/// the files' level, and every protocol message.
const DEV_TERMINAL_LEVEL: &str = "info,protocol=debug";

/// Starts logging into the files in `log_dir`, and in a dev build to the
/// terminal. If the files cannot be opened the terminal alone gets the logs,
/// and the returned [`TrayLogs`] says why there are no files (Save diagnostics
/// tells the user).
///
/// Call it once, as soon as the app's log folder is known.
pub fn init(log_dir: &Path) -> TrayLogs {
    let (files, tray_logs) = open(log_dir);
    subscriber(files, cfg!(debug_assertions)).init();
    if let TrayLogs::Unavailable(reason) = &tray_logs {
        tracing::error!(%reason, "the Tray app writes no log files");
    }
    tray_logs
}

/// The log files in `log_dir`, or why there are none.
fn open(log_dir: &Path) -> (Option<RollingLog>, TrayLogs) {
    match RollingLog::open(log_dir) {
        Ok(files) => (Some(files), TrayLogs::Folder(log_dir.to_owned())),
        Err(error) => (
            None,
            TrayLogs::Unavailable(format!(
                "cannot open the log folder {}: {error}",
                log_dir.display()
            )),
        ),
    }
}

/// What logs where: `files` at [`FILE_LEVEL`], and the terminal when asked for
/// (or when there are no files).
fn subscriber(files: Option<RollingLog>, terminal: bool) -> impl Subscriber + Send + Sync {
    let terminal = terminal || files.is_none();
    let file_layer = files.map(|files| {
        layer()
            .with_ansi(false)
            .with_writer(files)
            .with_filter(FILE_LEVEL)
    });
    let terminal_layer = terminal.then(|| layer().with_filter(terminal_filter()));
    tracing_subscriber::registry()
        .with(file_layer)
        .with(terminal_layer)
}

/// `RUST_LOG` if it is set, else the dev or release default.
fn terminal_filter() -> EnvFilter {
    EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new(if cfg!(debug_assertions) {
            DEV_TERMINAL_LEVEL
        } else {
            "info"
        })
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use test_support::TempFolder;

    fn log_text(folder: &Path) -> String {
        std::fs::read_to_string(folder.join("tinything.log")).unwrap_or_default()
    }

    #[test]
    fn the_files_get_info_and_up_and_never_what_is_below() {
        let folder = TempFolder::new("tray-logging");
        let (files, _) = open(folder.path());

        tracing::subscriber::with_default(subscriber(files, false), || {
            tracing::debug!("a debug line");
            tracing::info!("an info line");
            tracing::warn!("a warning");
        });

        let text = log_text(folder.path());
        assert!(
            text.contains("an info line") && text.contains("a warning"),
            "{text}"
        );
        assert!(!text.contains("a debug line"), "{text}");
    }

    #[test]
    fn protocol_messages_never_reach_the_files_titles_included() {
        let folder = TempFolder::new("tray-logging");
        let (files, _) = open(folder.path());

        // The terminal is on, as in a dev build, with whatever `RUST_LOG` the
        // environment has; the files are not affected by it.
        tracing::subscriber::with_default(subscriber(files, true), || {
            tracing::debug!(target: "protocol", "sent NowPlaying(title: \"Teardrop\")");
            tracing::trace!(target: "protocol", "received Teardrop");
        });

        assert!(!log_text(folder.path()).contains("Teardrop"));
    }

    #[test]
    fn a_log_folder_that_cannot_be_opened_is_said_not_hidden() {
        let folder = TempFolder::new("tray-logging");
        let a_file = folder.path().join("in-the-way");
        std::fs::write(&a_file, "x").unwrap();
        let log_dir = a_file.join("logs");

        let (files, tray_logs) = open(&log_dir);

        assert!(files.is_none());
        let TrayLogs::Unavailable(reason) = tray_logs else {
            panic!("the files should be off");
        };
        assert!(reason.contains("cannot open the log folder"), "{reason}");
        assert!(reason.contains("in-the-way"), "the place: {reason}");
    }

    #[test]
    fn a_log_folder_that_opens_is_the_one_the_archive_reads() {
        let folder = TempFolder::new("tray-logging");

        let (files, tray_logs) = open(folder.path());

        assert!(files.is_some());
        assert_eq!(tray_logs, TrayLogs::Folder(folder.path().to_owned()));
    }
}
