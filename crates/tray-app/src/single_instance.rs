//! One Tray app at a time (ticket 27). Two Tray apps take the Device's
//! connection from each other in turn and race the log files' renames
//! (`RollingLog`), so a second start does not run: it tells the running Tray
//! app to open its settings window and ends, without connecting to the Device.
//!
//! The guard is the `tauri-plugin-single-instance` plugin: a named mutex and
//! a hidden window of the running Tray app that a second start sends its
//! arguments to. The plugin runs while Tauri builds the app, so it has to be
//! the first plugin registered: a second start ends inside it (exit code 0),
//! before the session, the logs and the tray icon start. The operating system
//! lets the mutex go when the process ends, however it ends, so a start right
//! after a quit or a kill (the installer of a Tray app update does that) is
//! the first one.

use std::path::Path;
use tauri::Wry;
use tauri::plugin::TauriPlugin;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
use windows_core::HSTRING;

use crate::settings_window;

/// The plugin, to register before every other plugin. A second start makes
/// the running Tray app open its settings window (or bring it to the front);
/// the second start's arguments are ignored.
pub fn plugin() -> TauriPlugin<Wry> {
    tauri_plugin_single_instance::init(|app, _arguments, _folder| {
        tracing::info!("a second Tray app was started and ended; opening the settings window");
        settings_window::open(app);
    })
}

/// What a second start says on stderr when it was given options the running
/// Tray app will not use: the hand-check packages (`--device-app-package`,
/// `--os-package`). `None` when it was given none, as autostart's start is.
fn ignored_options_notice(
    device_app_package: Option<&Path>,
    os_package: Option<&Path>,
) -> Option<String> {
    let given: Vec<&str> = [
        device_app_package.map(|_| "--device-app-package"),
        os_package.map(|_| "--os-package"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if given.is_empty() {
        return None;
    }
    Some(format!(
        "A Tray app already runs, and it ignores {}. Quit it from its tray icon first, \
         then start again with the options.",
        given.join(" and ")
    ))
}

/// Says on stderr that the options are ignored when a Tray app already runs
/// and this start was given the hand-check packages. Call it before the
/// plugin starts: the second start ends inside the plugin, without a chance to
/// say anything after. `identifier` is the app's identifier (`tauri.conf.json`).
pub fn warn_when_options_are_ignored(
    identifier: &str,
    device_app_package: Option<&Path>,
    os_package: Option<&Path>,
) {
    if let Some(notice) = ignored_options_notice(device_app_package, os_package)
        && another_tray_app_runs(identifier)
    {
        eprintln!("{notice}");
    }
}

/// Whether the plugin's mutex exists, which it does while a Tray app that
/// started with the plugin runs. The name is the plugin's own (2.5.5 without
/// its `semver` feature: the app's identifier and `-sim`); the Cargo
/// requirement pins that version.
fn another_tray_app_runs(identifier: &str) -> bool {
    mutex_exists(&HSTRING::from(format!("{identifier}-sim")))
}

#[allow(unsafe_code)]
fn mutex_exists(name: &HSTRING) -> bool {
    // SAFETY: `name` is a NUL-terminated wide string that lives across the
    // call; the handle it returns is closed here.
    unsafe {
        match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, name) {
            Ok(handle) => {
                let _closed = CloseHandle(handle);
                true
            }
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Threading::CreateMutexW;

    #[test]
    fn a_start_without_the_packages_has_nothing_to_say() {
        assert_eq!(ignored_options_notice(None, None), None);
    }

    #[test]
    fn a_start_with_a_device_app_package_says_it_is_ignored() {
        let notice = ignored_options_notice(Some(Path::new("app.ttapp")), None)
            .expect("a notice for a package");
        assert!(notice.contains("already runs"), "{notice}");
        assert!(notice.contains("--device-app-package"), "{notice}");
        assert!(!notice.contains("--os-package"), "{notice}");
        assert!(notice.contains("Quit it"), "{notice}");
    }

    #[test]
    fn a_start_with_an_os_package_says_it_is_ignored() {
        let notice = ignored_options_notice(None, Some(Path::new("os.ttos")))
            .expect("a notice for a package");
        assert!(notice.contains("--os-package"), "{notice}");
        assert!(!notice.contains("--device-app-package"), "{notice}");
    }

    #[test]
    fn a_start_with_both_packages_names_both() {
        let notice =
            ignored_options_notice(Some(Path::new("app.ttapp")), Some(Path::new("os.ttos")))
                .expect("a notice for the packages");
        assert!(
            notice.contains("--device-app-package and --os-package"),
            "{notice}"
        );
    }

    #[test]
    #[allow(unsafe_code)]
    fn the_mutex_is_found_while_it_exists_and_not_after() {
        let identifier = format!("tiny-thing-test-{}", std::process::id());
        assert!(!another_tray_app_runs(&identifier));
        let name = HSTRING::from(format!("{identifier}-sim"));
        // SAFETY: `name` is a NUL-terminated wide string that lives across the call.
        let mutex = unsafe { CreateMutexW(None, false, &name) }.expect("a mutex");
        assert!(another_tray_app_runs(&identifier));
        // SAFETY: the handle is the one made above, closed once.
        unsafe { CloseHandle(mutex) }.expect("closed");
        assert!(!another_tray_app_runs(&identifier));
    }
}
