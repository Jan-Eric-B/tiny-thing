//! The commands the settings window calls. Their names are listed in
//! `command_names.rs` (for `build.rs`), registered in [`handler`] and granted
//! in `capabilities/settings.json`; a test keeps the three together.

use crate::diagnostics::{self, DiagnosticsSource, SaveOutcome};
use crate::settings_store::SettingsStore;
use crate::views::{self, SettingsView, StatusView};
use crate::windows_clock::WindowsClock;
use serde::{Serialize, Serializer};
use std::fmt::Display;
use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::pin::pin;
use std::sync::Arc;
use tauri::ipc::Channel;
use tauri::{AppHandle, State, WebviewWindow, WindowEvent};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_dialog::DialogExt;
use tokio::sync::{Notify, oneshot, watch};
use tray_core::app_update::AppUpdateProgress;
use tray_core::diagnostics::default_archive_name;
use tray_core::{ConnectionState, DeviceInfo};

/// What the settings window shows live: the state of the connection to the
/// Device, what the Device reported about itself and how far the App update
/// has got, for [`watch_status`].
#[derive(Debug, Clone)]
pub struct StatusWatch {
    pub state: watch::Receiver<ConnectionState>,
    pub device: watch::Receiver<Option<DeviceInfo>>,
    pub app_update: watch::Receiver<AppUpdateProgress>,
}

/// Why a command failed, as the settings window shows it.
#[derive(Debug)]
pub struct CommandError(String);

impl<E: Display> From<E> for CommandError {
    fn from(error: E) -> Self {
        Self(error.to_string())
    }
}

impl Serialize for CommandError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

/// The arguments the Tray app is started with at login: `--device` when the
/// Tray app runs with a Device address other than the default, and
/// `--device-app-package` when it was given a Device app package, so the
/// autostart entry keeps them.
pub fn autostart_args(
    device: SocketAddr,
    default_device: SocketAddr,
    device_app_package: Option<&Path>,
) -> Vec<String> {
    let mut args = Vec::new();
    if device != default_device {
        args.extend(["--device".to_owned(), device.to_string()]);
    }
    if let Some(package) = device_app_package {
        args.extend([
            "--device-app-package".to_owned(),
            package.display().to_string(),
        ]);
    }
    args
}

/// The handler of the settings window's commands.
pub fn handler() -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        autostart,
        save_diagnostics,
        set_autostart,
        settings,
        set_device_settings,
        watch_status,
    ]
}

/// Whether the Tray app starts at login. The Windows registry's Run key
/// answers: nothing about it is stored in a file.
#[tauri::command]
pub async fn autostart(app: AppHandle) -> Result<bool, CommandError> {
    Ok(app.autolaunch().is_enabled()?)
}

#[tauri::command]
pub async fn set_autostart(app: AppHandle, enabled: bool) -> Result<(), CommandError> {
    let autolaunch = app.autolaunch();
    if enabled {
        autolaunch.enable()?;
    } else {
        autolaunch.disable()?;
    }
    Ok(())
}

/// Save diagnostics: asks where to save the archive (a save dialog over the
/// settings window, offering a name with today's date), then saves the logs of
/// the Tray app and of the Device there. Resolves to what happened: saved (with
/// what is missing from the archive and why, if anything: the Device's logs, or
/// the Tray app's when it writes no log files), or cancelled by the user.
///
/// With the Device not connected this still saves the Tray app's logs; a Device
/// that is connected but does not answer holds the command for up to 5 seconds.
#[tauri::command]
pub async fn save_diagnostics(
    window: WebviewWindow,
    source: State<'_, DiagnosticsSource>,
) -> Result<SaveOutcome, CommandError> {
    let (chosen, choice) = oneshot::channel();
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Save diagnostics")
        .set_file_name(default_archive_name(&WindowsClock))
        .add_filter("Zip archive", &["zip"])
        .save_file(move |path| {
            // The window closed meanwhile: nobody hears the choice.
            let _ = chosen.send(path);
        });
    // A dialog that is gone without a choice counts as closed.
    let picked = match choice.await.ok().flatten() {
        Some(path) => Some(path.into_path()?),
        None => None,
    };
    let outcome = diagnostics::save(picked, &source).await;
    if let Err(error) = &outcome {
        tracing::error!(%error, "cannot save the diagnostics");
    }
    Ok(outcome?)
}

#[tauri::command]
pub async fn settings(store: State<'_, SettingsStore>) -> Result<SettingsView, CommandError> {
    Ok(views::settings_view(&store.current()))
}

/// Applies `settings` to the Device after bringing them into range, saves
/// them, and returns what was applied. When saving fails the settings stay
/// applied (the Device has them, and the window shows them) and the error
/// says that they will be lost when the Tray app quits; it is logged too.
#[tauri::command]
pub async fn set_device_settings(
    store: State<'_, SettingsStore>,
    settings: SettingsView,
) -> Result<SettingsView, CommandError> {
    let settings = views::device_settings(settings)?;
    if let Err(error) = store.apply(settings) {
        tracing::error!(%error, "cannot save the settings");
        return Err(CommandError(format!(
            "The settings are applied but could not be saved, so they are lost when TinyThing quits: {error}"
        )));
    }
    Ok(views::settings_view(&settings))
}

/// Sends the current state of the connection to the Device through
/// `on_status` at once and every change after it, until the window is
/// destroyed (sending to a destroyed window still succeeds, so the window
/// is watched).
#[tauri::command]
pub async fn watch_status(
    window: WebviewWindow,
    status: State<'_, StatusWatch>,
    on_status: Channel<StatusView>,
) -> Result<(), CommandError> {
    let destroyed = Arc::new(Notify::new());
    window.on_window_event({
        let destroyed = Arc::clone(&destroyed);
        move |event| {
            if matches!(event, WindowEvent::Destroyed) {
                destroyed.notify_one();
            }
        }
    });
    stream_status(
        status.inner().clone(),
        |status| on_status.send(status).is_ok(),
        destroyed.notified(),
    )
    .await;
    Ok(())
}

/// Calls `send` with the status for the current connection state, Device
/// info and App update progress and for each change of any of them, until
/// `send` returns false, `gone` completes or the connection is gone.
async fn stream_status(
    mut watch: StatusWatch,
    mut send: impl FnMut(StatusView) -> bool,
    gone: impl Future<Output = ()>,
) {
    let mut gone = pin!(gone);
    loop {
        let current = *watch.state.borrow_and_update();
        let info = watch.device.borrow_and_update().clone();
        let progress = *watch.app_update.borrow_and_update();
        if !send(StatusView::from_connection(
            current,
            info.as_ref(),
            progress,
        )) {
            return;
        }
        tokio::select! {
            () = &mut gone => return,
            changed = watch.state.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            changed = watch.device.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            changed = watch.app_update.changed() => {
                if changed.is_err() {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::command_names::COMMANDS;
    use crate::views::ConnectionView;
    use std::cell::RefCell;
    use tokio::sync::oneshot;
    use tray_core::LinkReason;

    /// What a connection shows, with the App update progress kept at `Idle`
    /// by the returned sender.
    fn watching(
        state: watch::Receiver<ConnectionState>,
        device: watch::Receiver<Option<DeviceInfo>>,
    ) -> (StatusWatch, watch::Sender<AppUpdateProgress>) {
        let progress = watch::Sender::new(AppUpdateProgress::Idle);
        let watch = StatusWatch {
            state,
            device,
            app_update: progress.subscribe(),
        };
        (watch, progress)
    }

    fn addr(text: &str) -> SocketAddr {
        text.parse().expect("a socket address")
    }

    #[test]
    fn the_default_device_adds_no_autostart_arguments() {
        let default = addr("127.0.0.1:7000");
        assert!(autostart_args(default, default, None).is_empty());
    }

    #[test]
    fn another_device_is_kept_in_the_autostart_arguments() {
        assert_eq!(
            autostart_args(addr("192.168.7.2:7000"), addr("127.0.0.1:7000"), None),
            ["--device", "192.168.7.2:7000"]
        );
    }

    #[tokio::test]
    async fn status_streams_the_current_state_then_every_change() {
        let (sender, receiver) = watch::channel(ConnectionState::NoLink);
        let (_info, info_receiver) = watch::channel(None);
        let (_keep, gone) = oneshot::channel::<()>();
        let (watch, _progress) = watching(receiver, info_receiver);
        let seen = RefCell::new(Vec::new());
        let streaming = stream_status(
            watch,
            |status| {
                seen.borrow_mut().push(status.connection);
                true
            },
            async {
                gone.await.ok();
            },
        );
        // A yield between the changes lets the stream see each of them.
        let changing = async {
            for state in [
                ConnectionState::Link(LinkReason::Attempting),
                ConnectionState::Connected,
            ] {
                tokio::task::yield_now().await;
                sender.send_replace(state);
            }
            tokio::task::yield_now().await;
            drop(sender);
        };
        tokio::join!(streaming, changing);
        assert_eq!(
            *seen.borrow(),
            [
                ConnectionView::NoLink,
                ConnectionView::Link,
                ConnectionView::Connected
            ]
        );
    }

    #[tokio::test]
    async fn status_streams_what_the_device_reports_as_it_changes() {
        use protocol::SoftwareVersion;
        let info = |app: Option<SoftwareVersion>| DeviceInfo {
            daemon_version: SoftwareVersion::new(0, 3, 1),
            status: protocol::DeviceStatus {
                app_version: app,
                ..protocol::DeviceStatus::default()
            },
        };
        let (state_sender, state) = watch::channel(ConnectionState::Connected);
        let (device_sender, device) = watch::channel(Some(info(None)));
        let (_keep, gone) = oneshot::channel::<()>();
        let (watch, _progress) = watching(state, device);
        let seen = RefCell::new(Vec::new());
        let streaming = stream_status(
            watch,
            |status| {
                seen.borrow_mut()
                    .push((status.connection, status.device.app_version));
                true
            },
            async {
                gone.await.ok();
            },
        );
        let changing = async {
            tokio::task::yield_now().await;
            device_sender.send_replace(Some(info(Some(SoftwareVersion::new(0, 3, 2)))));
            tokio::task::yield_now().await;
            device_sender.send_replace(None);
            state_sender.send_replace(ConnectionState::Link(LinkReason::Attempting));
            tokio::task::yield_now().await;
            drop(state_sender);
        };
        tokio::join!(streaming, changing);
        let seen = seen.into_inner();
        assert_eq!(seen[0], (ConnectionView::Connected, None));
        assert!(seen.contains(&(ConnectionView::Connected, Some("0.3.2".to_owned()))));
        assert_eq!(seen.last().unwrap(), &(ConnectionView::Link, None));
    }

    #[tokio::test]
    async fn status_streams_a_failed_app_update_when_it_is_reported() {
        use protocol::SoftwareVersion;
        use tray_core::app_update::UpdateFailure;
        let (_state_sender, state) = watch::channel(ConnectionState::Connected);
        let (_device_sender, device) = watch::channel(None);
        let (watch, progress) = watching(state, device);
        let (_keep, gone) = oneshot::channel::<()>();
        let seen = RefCell::new(Vec::new());
        let streaming = stream_status(
            watch,
            |status| {
                seen.borrow_mut().push(status.device.app_update);
                true
            },
            async {
                gone.await.ok();
            },
        );
        let changing = async {
            tokio::task::yield_now().await;
            progress.send_replace(AppUpdateProgress::Failed {
                version: SoftwareVersion::new(0, 3, 0),
                kept: Some(SoftwareVersion::new(0, 2, 0)),
                reason: UpdateFailure::RolledBack(protocol::RollbackReason::Crashed),
            });
            tokio::task::yield_now().await;
            drop(progress);
        };
        tokio::join!(streaming, changing);
        assert_eq!(
            *seen.borrow(),
            [
                None,
                Some("App update to 0.3.0 failed, kept 0.2.0".to_owned())
            ]
        );
    }

    #[tokio::test]
    async fn status_stops_when_the_window_is_gone() {
        // The sender stays alive: only the window being gone ends the stream.
        let (_sender, receiver) = watch::channel(ConnectionState::Connected);
        let (_info, info_receiver) = watch::channel(None);
        let (window_gone, gone) = oneshot::channel::<()>();
        let (watch, _progress) = watching(receiver, info_receiver);
        let sent = RefCell::new(0);
        let streaming = stream_status(
            watch,
            |_| {
                *sent.borrow_mut() += 1;
                true
            },
            async {
                gone.await.ok();
            },
        );
        let closing = async {
            tokio::task::yield_now().await;
            window_gone.send(()).expect("the stream still listens");
        };
        tokio::join!(streaming, closing);
        assert_eq!(*sent.borrow(), 1);
    }

    #[tokio::test]
    async fn status_stops_when_sending_fails() {
        let (_sender, receiver) = watch::channel(ConnectionState::Connected);
        let (_info, info_receiver) = watch::channel(None);
        let (watch, _progress) = watching(receiver, info_receiver);
        let mut calls = 0;
        stream_status(
            watch,
            |_| {
                calls += 1;
                false
            },
            std::future::pending(),
        )
        .await;
        assert_eq!(calls, 1);
    }

    /// The names in `command_names.rs` (which `build.rs` uses), in `handler`
    /// and in the capability are the same.
    #[test]
    fn the_command_lists_do_not_drift() {
        let source = include_str!("commands.rs");
        let marker = "generate_handler![";
        let start = source.find(marker).expect("the handler") + marker.len();
        let end = start + source[start..].find(']').expect("the end of the handler");
        let mut registered: Vec<&str> = source[start..end]
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .collect();
        registered.sort_unstable();
        let mut listed = COMMANDS.to_vec();
        listed.sort_unstable();
        assert_eq!(registered, listed, "handler and command_names.rs differ");

        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/settings.json"))
                .expect("the capability is JSON");
        assert_eq!(
            capability["windows"],
            serde_json::json!([crate::settings_window::LABEL])
        );
        let mut granted: Vec<&str> = capability["permissions"]
            .as_array()
            .expect("the capability's permissions")
            .iter()
            .map(|permission| permission.as_str().expect("a permission name"))
            .collect();
        granted.sort_unstable();
        let mut expected: Vec<String> = COMMANDS
            .iter()
            .map(|name| format!("allow-{}", name.replace('_', "-")))
            .collect();
        expected.sort_unstable();
        assert_eq!(
            granted, expected,
            "the capability and command_names.rs differ"
        );
    }
}
