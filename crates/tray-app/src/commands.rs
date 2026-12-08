//! The commands the settings window calls. Their names are listed in
//! `command_names.rs` (for `build.rs`), registered in [`handler`] and granted
//! in `capabilities/settings.json`; a test keeps the three together.

use crate::HandCheckPackages;
use crate::diagnostics::{self, DiagnosticsSource, SaveOutcome};
use crate::self_update::{self, SelfUpdate};
use crate::settings_store::SettingsStore;
use crate::views::{self, SettingsView, StatusView};
use crate::windows_clock::WindowsClock;
use serde::{Serialize, Serializer};
use std::fmt::Display;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::pin;
use std::sync::Arc;
use tauri::ipc::Channel;
use tauri::{AppHandle, State, WebviewWindow, WindowEvent};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_dialog::DialogExt;
use tokio::sync::{Notify, oneshot, watch};
use tray_core::app_update::AppUpdateProgress;
use tray_core::diagnostics::default_archive_name;
use tray_core::os_update::OsUpdateProgress;
use tray_core::usb::CarThing;
use tray_core::{ConnectionState, DeviceInfo};

/// What the settings window and the tray icon show live: the state of the
/// connection to the Device, what the Device reported about itself, how far
/// the App update and the OS update have got and what the plugged-in Car
/// Thing calls for. [`snapshot`](Self::snapshot) reads all of it,
/// [`changed`](Self::changed) waits for the next change.
#[derive(Debug, Clone)]
pub struct StatusWatch {
    state: watch::Receiver<ConnectionState>,
    device: watch::Receiver<Option<DeviceInfo>>,
    app_update: watch::Receiver<AppUpdateProgress>,
    os_update: watch::Receiver<OsUpdateProgress>,
    car_thing: watch::Receiver<Option<CarThing>>,
    /// Whether the Car Thing is still followed: once it is not, the rest goes
    /// on with the last one seen.
    car_thing_followed: bool,
}

/// What a [`StatusWatch`] shows at one moment.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub state: ConnectionState,
    pub device: Option<DeviceInfo>,
    pub app_update: AppUpdateProgress,
    pub os_update: OsUpdateProgress,
    /// The plugged-in Car Thing, settled ([`tray_core::guidance::GuidanceWatch`]).
    pub car_thing: Option<CarThing>,
}

impl StatusWatch {
    pub fn new(
        state: watch::Receiver<ConnectionState>,
        device: watch::Receiver<Option<DeviceInfo>>,
        app_update: watch::Receiver<AppUpdateProgress>,
        os_update: watch::Receiver<OsUpdateProgress>,
        car_thing: watch::Receiver<Option<CarThing>>,
    ) -> Self {
        Self {
            state,
            device,
            app_update,
            os_update,
            car_thing,
            car_thing_followed: true,
        }
    }

    /// What there is to show now; [`changed`](Self::changed) waits for what
    /// comes after it.
    pub fn snapshot(&mut self) -> Snapshot {
        Snapshot {
            state: *self.state.borrow_and_update(),
            device: self.device.borrow_and_update().clone(),
            app_update: *self.app_update.borrow_and_update(),
            os_update: *self.os_update.borrow_and_update(),
            car_thing: *self.car_thing.borrow_and_update(),
        }
    }

    /// Waits for a change since the last [`snapshot`](Self::snapshot): true
    /// then, false once the connection is gone. The Car Thing no longer being
    /// followed ends nothing: it counts as a change, and the rest goes on with
    /// the last one seen.
    pub async fn changed(&mut self) -> bool {
        let Self {
            state,
            device,
            app_update,
            os_update,
            car_thing,
            car_thing_followed,
        } = self;
        tokio::select! {
            changed = state.changed() => changed.is_ok(),
            changed = device.changed() => changed.is_ok(),
            changed = app_update.changed() => changed.is_ok(),
            changed = os_update.changed() => changed.is_ok(),
            changed = car_thing.changed(), if *car_thing_followed => {
                *car_thing_followed = changed.is_ok();
                true
            }
        }
    }
}

/// The senders a [`StatusWatch`] follows in a test (they must stay alive: a
/// [`StatusWatch`] ends when one of them is gone but the Car Thing's).
#[cfg(test)]
pub struct StatusSenders {
    pub state: watch::Sender<ConnectionState>,
    pub device: watch::Sender<Option<DeviceInfo>>,
    pub app_update: watch::Sender<AppUpdateProgress>,
    pub os_update: watch::Sender<OsUpdateProgress>,
    pub car_thing: watch::Sender<Option<CarThing>>,
}

#[cfg(test)]
impl StatusSenders {
    /// Senders of `state`, no Device info, the App and OS update progress at
    /// `Idle` and no Car Thing, and the [`StatusWatch`] that follows them.
    pub fn watching(state: ConnectionState) -> (Self, StatusWatch) {
        let senders = Self {
            state: watch::Sender::new(state),
            device: watch::Sender::new(None),
            app_update: watch::Sender::new(AppUpdateProgress::Idle),
            os_update: watch::Sender::new(OsUpdateProgress::Idle),
            car_thing: watch::Sender::new(None),
        };
        let watch = StatusWatch::new(
            senders.state.subscribe(),
            senders.device.subscribe(),
            senders.app_update.subscribe(),
            senders.os_update.subscribe(),
            senders.car_thing.subscribe(),
        );
        (senders, watch)
    }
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
/// `--device-app-package` and `--os-package` when it was given a Device app
/// package or a TinyThing OS package, so the autostart entry keeps them.
///
/// The autostart entry is one command line (the autostart plugin joins the
/// arguments with spaces, unquoted), which Windows splits again when it starts
/// the Tray app at login, in another folder than this one. So an argument
/// that holds whitespace comes quoted ([`quote_argument`]) and a package path
/// comes absolute.
pub fn autostart_args(
    device: SocketAddr,
    default_device: SocketAddr,
    packages: &HandCheckPackages,
) -> Vec<String> {
    let mut args = Vec::new();
    if device != default_device {
        args.extend(["--device".to_owned(), device.to_string()]);
    }
    for (option, package) in packages.given() {
        let package = std::path::absolute(package).unwrap_or_else(|error| {
            tracing::warn!(%error, option, package = %package.display(), "cannot make the package path absolute for autostart");
            package.to_path_buf()
        });
        args.extend([option.to_owned(), package.display().to_string()]);
    }
    args.iter().map(|arg| quote_argument(arg)).collect()
}

/// `argument` as one argument of a Windows command line: unchanged unless it
/// is empty or holds a space, a tab or a quote, then in quotes, with the
/// quotes inside it and the backslashes before a quote escaped (the rules the
/// C runtime, so Rust's `std::env::args`, splits a command line by).
fn quote_argument(argument: &str) -> String {
    if !argument.is_empty() && !argument.contains([' ', '\t', '"']) {
        return argument.to_owned();
    }
    let mut quoted = String::from('"');
    let mut backslashes = 0;
    for character in argument.chars() {
        match character {
            '\\' => backslashes += 1,
            '"' => {
                quoted.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            other => {
                quoted.extend(std::iter::repeat_n('\\', backslashes));
                quoted.push(other);
                backslashes = 0;
            }
        }
    }
    // The closing quote must not be escaped by what comes before it.
    quoted.extend(std::iter::repeat_n('\\', backslashes * 2));
    quoted.push('"');
    quoted
}

/// The handler of the settings window's commands.
pub fn handler() -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        autostart,
        check_updates,
        save_diagnostics,
        set_autostart,
        set_check_updates,
        settings,
        set_device_settings,
        preview_device_settings,
        watch_status,
        self_update::commands::check_now,
        self_update::commands::install_now,
        self_update::commands::watch_self_update,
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

/// Whether the Tray app checks for updates of itself on start and every 24
/// hours.
#[tauri::command]
pub async fn check_updates(store: State<'_, SettingsStore>) -> Result<bool, CommandError> {
    Ok(store.check_updates())
}

/// Turns the update checks on or off and saves the setting. When saving fails
/// the setting stays applied and the error says it is lost when the Tray app
/// quits; it is logged too. Turning them off discards a downloaded update.
#[tauri::command]
pub async fn set_check_updates(
    store: State<'_, SettingsStore>,
    self_update: State<'_, SelfUpdate>,
    enabled: bool,
) -> Result<(), CommandError> {
    let saved = store.set_check_updates(enabled);
    if let Err(error) = self_update.checks_toggled(enabled) {
        // A build that does not update itself has nothing to turn on or off.
        tracing::debug!(%error, "the update service did not hear the toggle");
    }
    if let Err(error) = saved {
        tracing::error!(%error, "cannot save the update checks setting");
        return Err(CommandError(format!(
            "The setting is applied but could not be saved, so it is lost when TinyThing quits: {error}"
        )));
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

/// Applies `settings` to the Device without saving them, for a slider that is
/// being dragged; the settings window saves with `set_device_settings` when
/// the slider is let go.
#[tauri::command]
pub async fn preview_device_settings(
    store: State<'_, SettingsStore>,
    settings: SettingsView,
) -> Result<(), CommandError> {
    store.preview(views::device_settings(settings)?);
    Ok(())
}

/// Sends the current state of the connection to the Device through
/// `on_status` at once and every change after it, until the window is
/// destroyed.
#[tauri::command]
pub async fn watch_status(
    window: WebviewWindow,
    status: State<'_, StatusWatch>,
    on_status: Channel<StatusView>,
) -> Result<(), CommandError> {
    stream_status(
        status.inner().clone(),
        |status| on_status.send(status).is_ok(),
        destroyed(&window),
    )
    .await;
    Ok(())
}

/// Completes when `window` is destroyed. A command that streams to the
/// window stops then: sending to a destroyed window still succeeds, so the
/// window itself is watched.
pub fn destroyed(window: &WebviewWindow) -> impl Future<Output = ()> + use<> {
    let destroyed = Arc::new(Notify::new());
    window.on_window_event({
        let destroyed = Arc::clone(&destroyed);
        move |event| {
            if matches!(event, WindowEvent::Destroyed) {
                // Kept until awaited, so a window destroyed before the first
                // poll is not missed.
                destroyed.notify_one();
            }
        }
    });
    async move { destroyed.notified().await }
}

/// Calls `send` with the status for the current connection state, Device
/// info, App and OS update progress and plugged-in Car Thing and for each
/// change of it, until `send` returns false, `gone` completes or the
/// connection is gone ([`StatusWatch::changed`]).
async fn stream_status(
    mut watch: StatusWatch,
    mut send: impl FnMut(StatusView) -> bool,
    gone: impl Future<Output = ()>,
) {
    let mut gone = pin!(gone);
    let mut last = None;
    loop {
        let now = watch.snapshot();
        let status = StatusView::from_connection(
            now.state,
            now.device.as_ref(),
            now.app_update,
            now.os_update,
            now.car_thing,
        );
        // Much changes that the window does not show (the percentage of an
        // App update, say): it hears of what it can show.
        if last.as_ref() != Some(&status) {
            last = Some(status.clone());
            if !send(status) {
                return;
            }
        }
        tokio::select! {
            () = &mut gone => return,
            changed = watch.changed() => {
                if !changed {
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
    use std::path::Path;
    use tokio::sync::oneshot;
    use tray_core::LinkReason;
    use tray_core::os_update::OsUpdateProgress;

    fn addr(text: &str) -> SocketAddr {
        text.parse().expect("a socket address")
    }

    #[test]
    fn the_default_device_adds_no_autostart_arguments() {
        let default = addr("127.0.0.1:7000");
        assert!(autostart_args(default, default, &HandCheckPackages::default()).is_empty());
    }

    #[test]
    fn another_device_is_kept_in_the_autostart_arguments() {
        assert_eq!(
            autostart_args(
                addr("192.168.7.2:7000"),
                addr("127.0.0.1:7000"),
                &HandCheckPackages::default()
            ),
            ["--device", "192.168.7.2:7000"]
        );
    }

    #[test]
    fn an_argument_with_a_space_is_quoted_in_the_autostart_arguments() {
        // The Run key holds one command line, `<exe> <arguments joined by
        // spaces>`, which Windows splits again at the spaces outside quotes.
        let args = autostart_args(
            addr("127.0.0.1:7000"),
            addr("127.0.0.1:7000"),
            &HandCheckPackages {
                device_app: Some(r"D:\my builds\device app.ttapp".into()),
                os: None,
            },
        );
        assert_eq!(
            args,
            ["--device-app-package", r#""D:\my builds\device app.ttapp""#]
        );
    }

    #[test]
    fn a_relative_package_path_is_made_absolute_for_the_autostart_arguments() {
        // Login starts the Tray app in another folder than this one.
        let args = autostart_args(
            addr("127.0.0.1:7000"),
            addr("127.0.0.1:7000"),
            &HandCheckPackages {
                device_app: Some(r"builds\app.ttapp".into()),
                os: None,
            },
        );
        let package = Path::new(&args[1]);
        assert!(package.is_absolute(), "{package:?}");
        assert!(package.ends_with(r"builds\app.ttapp"), "{package:?}");
    }

    #[test]
    fn a_named_os_package_is_kept_absolute_and_quoted_in_the_autostart_arguments() {
        let default = addr("127.0.0.1:7000");
        let args = autostart_args(
            default,
            default,
            &HandCheckPackages {
                device_app: None,
                os: Some(r"os builds\tinything-os.ttos".into()),
            },
        );
        assert_eq!(args[0], "--os-package");
        assert!(args[1].starts_with('"'), "{args:?}");
        let package = args[1].trim_matches('"');
        assert!(Path::new(package).is_absolute(), "{package:?}");
        assert!(
            package.ends_with(r"os builds\tinything-os.ttos"),
            "{package:?}"
        );
        assert_eq!(args.len(), 2);
    }

    #[test]
    fn both_packages_are_kept_in_the_autostart_arguments() {
        let default = addr("127.0.0.1:7000");
        assert_eq!(
            autostart_args(
                default,
                default,
                &HandCheckPackages {
                    device_app: Some(r"D:\a.ttapp".into()),
                    os: Some(r"D:\b.ttos".into()),
                }
            ),
            [
                "--device-app-package",
                r"D:\a.ttapp",
                "--os-package",
                r"D:\b.ttos"
            ]
        );
    }

    #[test]
    fn quoting_follows_the_rules_windows_splits_a_command_line_by() {
        for (argument, quoted) in [
            ("plain", "plain"),
            ("", r#""""#),
            ("two words", r#""two words""#),
            ("tab\there", "\"tab\there\""),
            (r#"say "hi""#, r#""say \"hi\"""#),
            // Backslashes count only before a quote, and the closing one is
            // such a quote.
            (r"C:\my dir\", r#""C:\my dir\\""#),
            (r"C:\my dir\file", r#""C:\my dir\file""#),
            (r#"a\"b c"#, r#""a\\\"b c""#),
        ] {
            assert_eq!(quote_argument(argument), quoted, "{argument:?}");
        }
    }

    #[tokio::test]
    async fn status_streams_the_current_state_then_every_change() {
        let (_keep, gone) = oneshot::channel::<()>();
        let (senders, watch) = StatusSenders::watching(ConnectionState::NoLink);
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
                senders.state.send_replace(state);
            }
            tokio::task::yield_now().await;
            drop(senders.state);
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
        let (_keep, gone) = oneshot::channel::<()>();
        let (senders, watch) = StatusSenders::watching(ConnectionState::Connected);
        senders.device.send_replace(Some(info(None)));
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
            senders
                .device
                .send_replace(Some(info(Some(SoftwareVersion::new(0, 3, 2)))));
            tokio::task::yield_now().await;
            senders.device.send_replace(None);
            senders
                .state
                .send_replace(ConnectionState::Link(LinkReason::Attempting));
            tokio::task::yield_now().await;
            drop(senders.state);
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
        let (senders, watch) = StatusSenders::watching(ConnectionState::Connected);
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
            senders.app_update.send_replace(AppUpdateProgress::Failed {
                version: SoftwareVersion::new(0, 3, 0),
                kept: Some(SoftwareVersion::new(0, 2, 0)),
                reason: UpdateFailure::RolledBack(protocol::RollbackReason::Crashed),
            });
            tokio::task::yield_now().await;
            drop(senders.app_update);
        };
        tokio::join!(streaming, changing);
        assert_eq!(
            *seen.borrow(),
            [
                None,
                Some("App update to 0.3.0 failed (crashed), kept 0.2.0".to_owned())
            ]
        );
    }

    #[tokio::test]
    async fn status_streams_a_failed_os_update_when_it_is_reported() {
        use protocol::{FallbackReason, SoftwareVersion};
        use tray_core::os_update::OsUpdateFailure;
        let (senders, watch) = StatusSenders::watching(ConnectionState::Connected);
        let (_keep, gone) = oneshot::channel::<()>();
        let seen = RefCell::new(Vec::new());
        let streaming = stream_status(
            watch,
            |status| {
                seen.borrow_mut().push(status.device.os_update);
                true
            },
            async {
                gone.await.ok();
            },
        );
        let changing = async {
            tokio::task::yield_now().await;
            senders.os_update.send_replace(OsUpdateProgress::Failed {
                version: SoftwareVersion::new(0, 3, 0),
                kept: Some(SoftwareVersion::new(0, 2, 0)),
                reason: OsUpdateFailure::FellBack(FallbackReason::NeverConfirmed),
            });
            tokio::task::yield_now().await;
            drop(senders.os_update);
        };
        tokio::join!(streaming, changing);
        assert_eq!(
            *seen.borrow(),
            [
                None,
                Some(
                    "OS update to 0.3.0 failed (did not start three times), kept 0.2.0".to_owned()
                )
            ]
        );
    }

    #[tokio::test]
    async fn status_skips_changes_that_leave_what_the_window_shows_as_it_is() {
        use protocol::{Percent, SoftwareVersion};
        let (senders, watch) = StatusSenders::watching(ConnectionState::Connected);
        let (_keep, gone) = oneshot::channel::<()>();
        let seen = RefCell::new(0);
        let streaming = stream_status(
            watch,
            |_| {
                *seen.borrow_mut() += 1;
                true
            },
            async {
                gone.await.ok();
            },
        );
        let changing = async {
            let version = SoftwareVersion::new(0, 3, 0);
            for percent in [0, 50, 100] {
                tokio::task::yield_now().await;
                senders.app_update.send_replace(AppUpdateProgress::Sending {
                    version,
                    percent: Percent::new(percent).unwrap(),
                });
            }
            tokio::task::yield_now().await;
            senders
                .app_update
                .send_replace(AppUpdateProgress::Done { version });
            tokio::task::yield_now().await;
            drop(senders.app_update);
        };
        tokio::join!(streaming, changing);
        assert_eq!(*seen.borrow(), 1, "only the first status was new");
    }

    #[tokio::test]
    async fn status_streams_the_guidance_as_it_appears_changes_and_clears() {
        use crate::guidance_words::GuidanceKindView;
        use tray_core::usb::OldFirmware;
        let (senders, watch) =
            StatusSenders::watching(ConnectionState::Link(LinkReason::Attempting));
        let (_keep, gone) = oneshot::channel::<()>();
        let seen = RefCell::new(Vec::new());
        let streaming = stream_status(
            watch,
            |status| {
                seen.borrow_mut()
                    .push(status.guidance.map(|guidance| guidance.kind));
                true
            },
            async {
                gone.await.ok();
            },
        );
        let changing = async {
            for found in [
                Some(CarThing::OldFirmware(OldFirmware::ThingLabs)),
                Some(CarThing::RecoveryMode),
                Some(CarThing::TinyThing),
            ] {
                // Enough turns for the stream to see each of them.
                for _ in 0..5 {
                    tokio::task::yield_now().await;
                }
                senders.car_thing.send_replace(found);
            }
            tokio::task::yield_now().await;
            drop(senders.state);
        };
        tokio::join!(streaming, changing);
        assert_eq!(
            *seen.borrow(),
            [
                None,
                Some(GuidanceKindView::EnterRecoveryMode),
                Some(GuidanceKindView::Flash),
                None
            ]
        );
    }

    #[tokio::test]
    async fn status_skips_a_car_thing_that_changes_nothing_the_window_shows() {
        use tray_core::usb::OldFirmware;
        let (senders, watch) =
            StatusSenders::watching(ConnectionState::Link(LinkReason::Attempting));
        senders
            .car_thing
            .send_replace(Some(CarThing::OldFirmware(OldFirmware::ThingLabs)));
        let (_keep, gone) = oneshot::channel::<()>();
        let seen = RefCell::new(0);
        let streaming = stream_status(
            watch,
            |_| {
                *seen.borrow_mut() += 1;
                true
            },
            async {
                gone.await.ok();
            },
        );
        let changing = async {
            tokio::task::yield_now().await;
            senders
                .car_thing
                .send_replace(Some(CarThing::OldFirmware(OldFirmware::ThingLabs)));
            tokio::task::yield_now().await;
            drop(senders.state);
        };
        tokio::join!(streaming, changing);
        assert_eq!(*seen.borrow(), 1);
    }

    #[tokio::test]
    async fn status_survives_the_car_thing_no_longer_being_followed() {
        let (senders, watch) = StatusSenders::watching(ConnectionState::NoLink);
        senders.car_thing.send_replace(Some(CarThing::RecoveryMode));
        let (_keep, gone) = oneshot::channel::<()>();
        let seen = RefCell::new(Vec::new());
        let streaming = stream_status(
            watch,
            |status| {
                seen.borrow_mut()
                    .push((status.connection, status.guidance.is_some()));
                true
            },
            async {
                gone.await.ok();
            },
        );
        let changing = async {
            tokio::task::yield_now().await;
            drop(senders.car_thing);
            for _ in 0..5 {
                tokio::task::yield_now().await;
            }
            senders.state.send_replace(ConnectionState::Connected);
            for _ in 0..5 {
                tokio::task::yield_now().await;
            }
            drop(senders.state);
        };
        tokio::join!(streaming, changing);
        assert_eq!(
            *seen.borrow(),
            [
                (ConnectionView::NoLink, true),
                (ConnectionView::Connected, true)
            ]
        );
    }

    #[tokio::test]
    async fn status_stops_when_the_window_is_gone() {
        // The sender stays alive: only the window being gone ends the stream.
        let (window_gone, gone) = oneshot::channel::<()>();
        let (_senders, watch) = StatusSenders::watching(ConnectionState::Connected);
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
        let (_senders, watch) = StatusSenders::watching(ConnectionState::Connected);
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
        // A command of another module is registered by its path.
        let mut registered: Vec<&str> = source[start..end]
            .split(',')
            .map(|name| name.trim().rsplit("::").next().unwrap_or_default())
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
            // The opener's permission is an object with a scope of URLs, not
            // a command of this app: `the_settings_window_opens_only_its_two_pages` checks it.
            .filter_map(|permission| permission.as_str())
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

    /// The only thing the settings window may open in the browser: the pages
    /// it links to (Zadig in the Flash guidance, the releases page in the
    /// updates section). The webview reports a clicked link in its
    /// normalized form, which is the text the scope compares.
    #[test]
    fn the_settings_window_opens_only_its_two_pages() {
        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/settings.json"))
                .expect("the capability is JSON");
        let openers: Vec<&serde_json::Value> = capability["permissions"]
            .as_array()
            .expect("the capability's permissions")
            .iter()
            .filter(|permission| !permission.is_string())
            .collect();
        assert_eq!(openers.len(), 1, "{openers:?}");
        assert_eq!(openers[0]["identifier"], "opener:allow-open-url");
        assert_eq!(
            openers[0]["allow"],
            serde_json::json!([
                { "url": "https://zadig.akeo.ie/" },
                { "url": "https://github.com/Jan-Eric-B/tiny-thing/releases" }
            ])
        );
        // The Flash guidance links only to a page that is allowed.
        let flash = crate::guidance_words::GuidanceView::from(
            tray_core::guidance::Guidance::for_car_thing(tray_core::usb::CarThing::RecoveryMode)
                .expect("recovery mode calls for guidance"),
        );
        for link in flash.steps.iter().filter_map(|step| step.link.as_deref()) {
            assert!(
                openers[0]["allow"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| entry["url"] == link),
                "{link} is not allowed"
            );
        }
    }
}
