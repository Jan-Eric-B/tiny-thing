//! The Tray shell: a Tauri app with an icon in the notification area and no
//! window (so no taskbar entry either) until the settings window is opened
//! from the icon's menu. The icon and its tooltip show the state of the
//! connection to the Device.

use crate::commands::{self, StatusWatch};
use crate::diagnostics::DiagnosticsSource;
use crate::forwarding::{Stopped, forward_to_device};
use crate::self_update::menu::{self as update_menu, INSTALL_UPDATE};
use crate::self_update::{DeviceUpdates, SelfUpdate, tauri_updater};
use crate::settings_store::SettingsStore;
use crate::tauri_notifier::TauriNotifier;
use crate::windows_usb::WindowsUsbDevices;
use crate::{bundled_app, bundled_os, connection_icon, logging, settings_window, single_instance};
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;
use tauri::async_runtime::{self, JoinHandle};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::{App, AppHandle, Manager, RunEvent};
use tokio::sync::{oneshot, watch};
use tray_core::announce::Announcer;
use tray_core::app_update::AppUpdateProgress;
use tray_core::guidance::{Guidance, GuidanceKind, GuidanceWatch};
use tray_core::os_update::OsUpdateProgress;
use tray_core::settings::SettingsFile;
use tray_core::usb::CarThing;
use tray_core::{Connection, ConnectionState};

/// The tray icon's id.
pub const TRAY_ICON: &str = "tiny-thing";

const SETTINGS: &str = "settings";
const QUIT: &str = "quit";

/// How long Quit waits for forwarding to remove its Windows event handlers.
const STOP_TIMEOUT: Duration = Duration::from_secs(2);

/// Why the Tray app could not run.
#[derive(Debug, thiserror::Error)]
pub enum ShellError {
    #[error(transparent)]
    Tauri(#[from] tauri::Error),
    /// The app icon is bundled with every build (`tauri.conf.json`); the tray
    /// icon is made from it.
    #[error("the app icon is not bundled")]
    NoAppIcon,
}

/// Runs the Tray app until Quit is chosen from the tray icon's menu, then
/// stops forwarding to the Device and returns the exit code Tauri reports.
/// Closing the settings window does not quit the Tray app. `default_device`
/// is the address `--device` has when it is not given: autostart keeps
/// `device` only when it differs.
///
/// The tray icon follows the connection to the Device. When forwarding stops
/// before Quit, the icon shows No link and the tooltip says why: the Tray app
/// has no window, and a release build no console.
///
/// `device_app_package` is the Device app package `--device-app-package` names
/// (`None`: the one next to the executable, if there is one; without a
/// package no App update is sent).
///
/// `os_package` is the TinyThing OS package `--os-package` names (`None`: the
/// one next to the executable, if there is one; without a package no OS
/// update is sent).
///
/// One Tray app runs at a time ([`single_instance`]): when another one runs,
/// this call does not return. The other one opens its settings window and this
/// process ends, before the session, the logs and the tray icon start.
pub fn run(
    device: SocketAddr,
    default_device: SocketAddr,
    device_app_package: Option<&Path>,
    os_package: Option<&Path>,
) -> Result<i32, ShellError> {
    let context = tauri::generate_context!();
    let self_updating = tauri_updater::configured(
        cfg!(debug_assertions),
        context.config().plugins.0.contains_key("updater"),
    );
    // Before the plugin ends a second start, which says nothing afterwards.
    single_instance::warn_when_options_are_ignored(
        &context.config().identifier,
        device_app_package,
        os_package,
    );
    // The single-instance plugin first: it ends a second start while it is
    // set up, so no other plugin and nothing after it runs then.
    let builder = tauri::Builder::default().plugin(single_instance::plugin());
    let app = tauri_updater::with_plugin(builder, self_updating)
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .args(commands::autostart_args(
                    device,
                    default_device,
                    device_app_package,
                    os_package,
                ))
                .build(),
        )
        .plugin(tauri_plugin_dialog::init())
        // The notification of first-setup guidance: shown from Rust only
        // ([`TauriNotifier`]); no capability gives the settings window the
        // plugin's own commands.
        .plugin(tauri_plugin_notification::init())
        // Opens a link of the settings window in the browser: the capability
        // allows only the pages the settings window links to.
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(commands::handler())
        .build(context)?;
    // The log files are in the app's log folder, which Tauri knows only once
    // the app is built.
    let log_dir = app.path().app_log_dir()?;
    let tray_logs = logging::init(&log_dir);
    tracing::info!(version = %tray_core::TRAY_APP_VERSION, %device, "Tray app starting");
    // The settings file is in the app's config folder, which Tauri knows only
    // once the app is built.
    let settings_file = SettingsFile::new(app.path().app_config_dir()?.join("settings.json"));
    let (store, connection) = SettingsStore::open(settings_file, device);
    let connection = with_bundled_app(connection, device_app_package);
    let connection = with_bundled_os(connection, os_package);
    let state = connection.state();
    let app_update = connection.app_update();
    let os_update = connection.os_update();
    // Before anything shows: a pending Tray app update installs here, and
    // then the process ends.
    let self_update = tauri_updater::start(
        app.handle(),
        self_updating,
        store.check_updates(),
        DeviceUpdates {
            app: app_update.clone(),
            os: connection.os_update(),
        },
    );
    app.manage(self_update);
    // Lives until the Tray app quits: dropping it stops the watching.
    let first_setup = FirstSetup::start(app.handle());
    app.manage(StatusWatch {
        state: state.clone(),
        device: connection.device_info(),
        app_update: app_update.clone(),
        os_update: os_update.clone(),
        car_thing: first_setup.watch.car_thing(),
    });
    app.manage(DiagnosticsSource {
        device: connection.log_requester(),
        tray: tray_logs,
    });
    app.manage(store);
    let app_icon = app
        .default_window_icon()
        .cloned()
        .map(Image::to_owned)
        .ok_or(ShellError::NoAppIcon)?;
    let first = *state.borrow();
    let tray_icon = add_tray_icon(&app, &app_icon, first)?;
    let showing_state = async_runtime::spawn(show_state(
        state,
        app_update,
        os_update,
        first_setup.watch.car_thing(),
        tray_icon.clone(),
        app_icon.clone(),
    ));
    let (quit, quit_requested) = oneshot::channel::<()>();
    let forwarding = async_runtime::spawn(forward_to_device(connection, quit_requested));
    let shown = async_runtime::spawn(show_when_stopped(
        forwarding,
        showing_state,
        tray_icon,
        app_icon,
    ));

    let exit_code = app.run_return(|_, event| {
        // Without a window the event loop would end. Closing the settings
        // window asks to exit without a code; Quit exits with one.
        if let RunEvent::ExitRequested {
            api, code: None, ..
        } = event
        {
            api.prevent_exit();
        }
    });

    drop(quit);
    drop(first_setup);
    // The timer must be created inside the runtime, so in the async block.
    let stopped =
        async_runtime::block_on(async { tokio::time::timeout(STOP_TIMEOUT, shown).await });
    if stopped.is_err() {
        tracing::warn!("forwarding did not stop within {STOP_TIMEOUT:?}");
    }
    Ok(exit_code)
}

/// What follows the USB devices for a Car Thing that needs first setup:
/// the Car Thing, settled, and the announcing of the guidance it calls for
/// by notification. The words are the Tray app's ([`crate::guidance_words`]).
/// Dropping it stops all of it.
struct FirstSetup {
    watch: GuidanceWatch,
    _announcer: Announcer,
    _usb: WindowsUsbDevices,
}

impl FirstSetup {
    fn start(app: &AppHandle) -> Self {
        // The watching tasks are spawned inside the runtime.
        async_runtime::block_on(async {
            let usb = WindowsUsbDevices::start();
            let watch = GuidanceWatch::start(&usb);
            let announcer = Announcer::start(watch.car_thing(), TauriNotifier::new(app.clone()));
            Self {
                watch,
                _announcer: announcer,
                _usb: usb,
            }
        })
    }
}

/// `connection` that sends the Device app package it finds ([`bundled_app`])
/// to a Device that runs another Device app; unchanged, with a line in the
/// log, when there is none.
fn with_bundled_app(connection: Connection, given: Option<&Path>) -> Connection {
    let executable = std::env::current_exe().ok();
    let path = bundled_app::path(given, executable.as_deref());
    match bundled_app::load(path.as_deref()) {
        Some(bundled) => connection.with_device_app(bundled),
        None => connection,
    }
}

/// `connection` that sends the TinyThing OS package it finds
/// ([`bundled_os`]) to a Device that runs an older TinyThing OS; unchanged,
/// with a line in the log, when there is none.
fn with_bundled_os(connection: Connection, given: Option<&Path>) -> Connection {
    let executable = std::env::current_exe().ok();
    let found = bundled_os::path(given, executable.as_deref());
    match bundled_os::load(found) {
        Some(bundled) => connection.with_os(bundled),
        None => connection,
    }
}

fn add_tray_icon(
    app: &App,
    app_icon: &Image<'_>,
    state: ConnectionState,
) -> tauri::Result<TrayIcon> {
    let settings = MenuItem::with_id(app, SETTINGS, "Settings...", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, QUIT, "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&settings, &quit])?;
    // The "Install update" item comes and goes with the Tray app's own update.
    async_runtime::spawn(update_menu::follow(
        app.handle().clone(),
        menu.clone(),
        app.state::<SelfUpdate>().view(),
    ));
    TrayIconBuilder::with_id(TRAY_ICON)
        .icon(state_icon(app_icon, state))
        .tooltip(connection_icon::tooltip(
            state,
            AppUpdateProgress::Idle,
            OsUpdateProgress::Idle,
        ))
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app: &AppHandle, event| match event.id().as_ref() {
            SETTINGS => settings_window::open(app),
            INSTALL_UPDATE => {
                if let Err(error) = app.state::<SelfUpdate>().install_now() {
                    tracing::warn!(%error, "cannot install the update");
                }
            }
            QUIT => app.exit(0),
            _ => {}
        })
        .build(app)
}

/// The app icon as the tray icon shows it in `state`.
fn state_icon(app_icon: &Image<'_>, state: ConnectionState) -> Image<'static> {
    let pixels = connection_icon::icon_pixels(app_icon.rgba(), state);
    Image::new_owned(pixels, app_icon.width(), app_icon.height())
}

/// Shows each state of the connection in the tray icon and its tooltip, and
/// how far an App update or an OS update has got and the guidance a Car Thing
/// calls for in the tooltip, until the connection is gone.
async fn show_state(
    state: watch::Receiver<ConnectionState>,
    app_update: watch::Receiver<AppUpdateProgress>,
    os_update: watch::Receiver<OsUpdateProgress>,
    car_thing: watch::Receiver<Option<CarThing>>,
    tray_icon: TrayIcon,
    app_icon: Image<'static>,
) {
    let mut shown_icon = None;
    follow_state(
        state,
        app_update,
        os_update,
        car_thing,
        |current, progress, os_progress, guidance| {
            // Only the connection changes the icon; the progress changes often.
            if shown_icon != Some(current) {
                shown_icon = Some(current);
                if let Err(error) = tray_icon.set_icon(Some(state_icon(&app_icon, current))) {
                    tracing::warn!(%error, "cannot show the connection state in the tray icon");
                }
            }
            let tooltip = connection_icon::with_guidance(
                connection_icon::tooltip(current, progress, os_progress),
                guidance,
            );
            if let Err(error) = tray_icon.set_tooltip(Some(tooltip)) {
                tracing::warn!(%error, "cannot show the connection state in the tooltip");
            }
        },
    )
    .await;
}

/// Calls `show` with the connection state, the App update and OS update
/// progress and the kind of guidance the plugged-in Car Thing calls for, at
/// first and on each change of what they show, until the connection is gone.
/// The Car Thing no longer being followed ends nothing: the rest goes on with
/// the last one seen.
async fn follow_state(
    mut state: watch::Receiver<ConnectionState>,
    mut app_update: watch::Receiver<AppUpdateProgress>,
    mut os_update: watch::Receiver<OsUpdateProgress>,
    mut car_thing: watch::Receiver<Option<CarThing>>,
    mut show: impl FnMut(ConnectionState, AppUpdateProgress, OsUpdateProgress, Option<GuidanceKind>),
) {
    let mut car_thing_followed = true;
    let mut last = None;
    loop {
        let current = *state.borrow_and_update();
        let progress = *app_update.borrow_and_update();
        let os_progress = *os_update.borrow_and_update();
        let guidance = car_thing
            .borrow_and_update()
            .and_then(Guidance::for_car_thing)
            .map(|guidance| guidance.kind());
        if last != Some((current, progress, os_progress, guidance)) {
            last = Some((current, progress, os_progress, guidance));
            show(current, progress, os_progress, guidance);
        }
        let ended = tokio::select! {
            changed = state.changed() => changed.is_err(),
            changed = app_update.changed() => changed.is_err(),
            changed = os_update.changed() => changed.is_err(),
            changed = car_thing.changed(), if car_thing_followed => {
                car_thing_followed = changed.is_ok();
                false
            }
        };
        if ended {
            return;
        }
    }
}

/// Waits for forwarding to end and, unless Quit ended it, logs why, shows
/// the No link icon (nothing is tried any more) and puts the reason into the
/// tooltip, once the state no longer shows there (forwarding owns the
/// connection, so it ends that too).
async fn show_when_stopped(
    forwarding: JoinHandle<Result<(), Stopped>>,
    showing_state: JoinHandle<()>,
    tray_icon: TrayIcon,
    app_icon: Image<'static>,
) {
    let stopped = forwarding.await;
    // Ends with the connection; an error only reports a panic there.
    let _shown = showing_state.await;
    let reason = match stopped {
        Ok(Ok(())) => return,
        Ok(Err(stopped)) => {
            tracing::error!(error = %stopped, "forwarding to the Device stopped");
            stopped.reason()
        }
        Err(error) => {
            tracing::error!(%error, "forwarding to the Device failed");
            "stopped after an internal error"
        }
    };
    if let Err(error) = tray_icon.set_icon(Some(state_icon(&app_icon, ConnectionState::NoLink))) {
        tracing::warn!(%error, "cannot show in the tray icon that forwarding stopped");
    }
    if let Err(error) = tray_icon.set_tooltip(Some(connection_icon::stopped_tooltip(reason))) {
        tracing::warn!(%error, "cannot show why forwarding stopped");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_state_is_still_shown_once_the_car_thing_is_no_longer_followed() {
        let (state_sender, state) = watch::channel(ConnectionState::NoLink);
        let (_progress, app_update) = watch::channel(AppUpdateProgress::Idle);
        let (_os_progress, os_update) = watch::channel(OsUpdateProgress::Idle);
        let (car_thing_sender, car_thing) = watch::channel(Some(CarThing::RecoveryMode));
        let mut shown = Vec::new();
        let following = follow_state(
            state,
            app_update,
            os_update,
            car_thing,
            |state, _, _, guidance| {
                shown.push((state, guidance));
            },
        );
        let changing = async {
            tokio::task::yield_now().await;
            drop(car_thing_sender);
            for _ in 0..5 {
                tokio::task::yield_now().await;
            }
            state_sender.send_replace(ConnectionState::Connected);
            for _ in 0..5 {
                tokio::task::yield_now().await;
            }
            drop(state_sender);
        };
        tokio::join!(following, changing);
        assert_eq!(
            shown,
            [
                (ConnectionState::NoLink, Some(GuidanceKind::Flash)),
                (ConnectionState::Connected, Some(GuidanceKind::Flash)),
            ]
        );
    }
}
