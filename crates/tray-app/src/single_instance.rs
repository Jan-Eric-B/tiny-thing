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

use tauri::plugin::TauriPlugin;
use tauri::{Wry, async_runtime};
use tauri_plugin_notification::NotificationExt;

use crate::settings_window;

/// The plugin, to register before every other plugin. A second start makes
/// the running Tray app open its settings window (or bring it to the front).
/// The second start's arguments are ignored; when they name hand-check
/// packages, the running Tray app says so in a notification.
pub fn plugin() -> TauriPlugin<Wry> {
    tauri_plugin_single_instance::init(|app, arguments, _folder| {
        tracing::info!("a second Tray app was started and ended; opening the settings window");
        settings_window::open(app);
        if let Some(body) = ignored_options_notice(&arguments) {
            tracing::warn!("a second Tray app was started with options it ignores: {body}");
            let app = app.clone();
            // Showing talks to Windows; the window's message loop goes on meanwhile.
            async_runtime::spawn_blocking(move || {
                if let Err(error) = app
                    .notification()
                    .builder()
                    .title(IGNORED_OPTIONS_TITLE)
                    .body(body)
                    .show()
                {
                    tracing::warn!(%error, "cannot show the notification");
                }
            });
        }
    })
}

/// The title of the notification [`ignored_options_notice`] is the body of.
const IGNORED_OPTIONS_TITLE: &str = "TinyThing is already running";

/// What the running Tray app tells the user when a second start (its
/// `arguments`, the program first) was given options the running Tray app
/// will not use: the hand-check packages (`--device-app-package`,
/// `--os-package`). `None` when it was given none, as autostart's start is,
/// or arguments that do not parse (that start ended before it got here).
fn ignored_options_notice(arguments: &[String]) -> Option<String> {
    use clap::Parser;

    let args = crate::Args::try_parse_from(arguments).ok()?;
    let given: Vec<&str> = args.packages.given().map(|(option, _)| option).collect();
    if given.is_empty() {
        return None;
    }
    let (options, them) = if given.len() == 1 {
        ("option", "it")
    } else {
        ("options", "them")
    };
    Some(format!(
        "{} ignored. Quit TinyThing from its tray icon first, then start it with the {options} \
         to use {them}.",
        given.join(" and ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(arguments: &[&str]) -> Option<String> {
        let arguments: Vec<String> = std::iter::once("tray-app.exe")
            .chain(arguments.iter().copied())
            .map(String::from)
            .collect();
        ignored_options_notice(&arguments)
    }

    #[test]
    fn a_start_without_the_packages_has_nothing_to_say() {
        assert_eq!(notice(&[]), None);
        assert_eq!(notice(&["--simulator"]), None);
    }

    #[test]
    fn a_start_with_an_os_package_says_it_is_ignored() {
        assert_eq!(
            notice(&["--os-package", "os.ttos"]).as_deref(),
            Some(
                "--os-package ignored. Quit TinyThing from its tray icon first, \
                 then start it with the option to use it."
            )
        );
    }

    #[test]
    fn a_start_with_a_device_app_package_names_only_that_option() {
        let notice = notice(&["--device-app-package=app.ttapp"]).expect("a notice");
        assert!(
            notice.starts_with("--device-app-package ignored."),
            "{notice}"
        );
        assert!(!notice.contains("--os-package"), "{notice}");
    }

    #[test]
    fn a_start_with_both_packages_names_both() {
        assert_eq!(
            notice(&[
                "--os-package",
                "os.ttos",
                "--device-app-package",
                "app.ttapp"
            ])
            .as_deref(),
            Some(
                "--device-app-package and --os-package ignored. Quit TinyThing from its tray \
                 icon first, then start it with the options to use them."
            )
        );
    }

    #[test]
    fn arguments_that_do_not_parse_have_nothing_to_say() {
        assert_eq!(notice(&["--no-such-option"]), None);
    }
}
