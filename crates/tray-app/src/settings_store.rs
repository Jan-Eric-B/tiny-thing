//! The settings of the running Tray app: the one place that changes them. A
//! change of the Device settings reaches the Device (through the
//! [`Connection`]'s settings channel); every change is saved to the settings
//! file. Free of Tauri, so it is tested with a folder in the temporary
//! directory.

use std::io;
use std::net::SocketAddr;
use std::sync::{Mutex, PoisonError};
use tokio::sync::watch;
use tray_core::Connection;
use tray_core::settings::{DeviceSettings, SettingsFile, TraySettings};

#[derive(Debug)]
pub struct SettingsStore {
    file: SettingsFile,
    live: watch::Sender<DeviceSettings>,
    /// Whether the Tray app checks for updates of itself.
    check_updates: watch::Sender<bool>,
    /// The settings as last saved (or loaded). Held from the change to the end
    /// of the save, so changes and saves happen in one order and the file
    /// never holds an older change than the Device or the Tray app has
    /// ([`SettingsFile::save`] needs saves not to overlap). A preview is not
    /// in it: it must not be saved by a change of another setting.
    applying: Mutex<TraySettings>,
}

impl SettingsStore {
    /// The store for `file`, and the [`Connection`] to `device` that sends
    /// the settings the file holds (the defaults for a missing or unreadable
    /// file) to the Device.
    pub fn open(file: SettingsFile, device: SocketAddr) -> (Self, Connection) {
        let saved = file.load();
        let connection = Connection::new(device, saved.device);
        let live = connection.device_settings();
        (
            Self {
                file,
                live,
                check_updates: watch::Sender::new(saved.check_updates),
                applying: Mutex::new(saved),
            },
            connection,
        )
    }

    /// The settings in force.
    pub fn current(&self) -> DeviceSettings {
        *self.live.borrow()
    }

    /// Whether the Tray app checks for updates of itself.
    pub fn check_updates(&self) -> bool {
        *self.check_updates.borrow()
    }

    /// Applies `settings` to the Device without saving them: for a slider
    /// that is still being dragged. The connection sends only the latest
    /// value, so quick previews are coalesced on the way to the Device. The
    /// final [`apply`](Self::apply) of the drag saves.
    pub fn preview(&self, settings: DeviceSettings) {
        let _applying = self.applying.lock().unwrap_or_else(PoisonError::into_inner);
        self.live.send_replace(settings);
    }

    /// Applies `settings` to the Device, then saves them. A failure to save
    /// does not undo the change: the Device keeps the new settings until the
    /// Tray app quits, and the error says they will not survive that.
    pub fn apply(&self, settings: DeviceSettings) -> io::Result<()> {
        // Nothing under the lock can leave it inconsistent, so a poisoned
        // one is as good as any.
        let mut applying = self.applying.lock().unwrap_or_else(PoisonError::into_inner);
        self.live.send_replace(settings);
        applying.device = settings;
        self.file.save(&applying)
    }

    /// Turns the Tray app's update checks on or off, then saves the setting.
    /// A failure to save does not undo the change, as with
    /// [`apply`](Self::apply).
    pub fn set_check_updates(&self, check_updates: bool) -> io::Result<()> {
        let mut applying = self.applying.lock().unwrap_or_else(PoisonError::into_inner);
        self.check_updates.send_replace(check_updates);
        applying.check_updates = check_updates;
        self.file.save(&applying)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::path::PathBuf;
    use tray_core::settings::{Brightness, ScreenOff, ScreenOffDelay};

    /// A folder of its own under the temporary folder, removed when dropped.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("tiny-thing-store-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn file(&self) -> SettingsFile {
            SettingsFile::new(self.0.join("config").join("settings.json"))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn device() -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], 9))
    }

    fn changed() -> DeviceSettings {
        let defaults = DeviceSettings::default();
        DeviceSettings {
            brightness: Brightness::new(40).unwrap(),
            screen_off: ScreenOff {
                enabled: true,
                after: ScreenOffDelay::new(60).unwrap(),
            },
            ..defaults
        }
    }

    #[test]
    fn a_new_tray_app_starts_with_the_defaults() {
        let folder = Folder::new("defaults");
        let (store, _connection) = SettingsStore::open(folder.file(), device());
        assert_eq!(store.current(), DeviceSettings::default());
    }

    #[test]
    fn a_change_reaches_the_connection_that_sends_it_to_the_device() {
        let folder = Folder::new("live");
        let (store, connection) = SettingsStore::open(folder.file(), device());
        store.apply(changed()).unwrap();
        assert_eq!(store.current(), changed());
        assert_eq!(*connection.device_settings().borrow(), changed());
    }

    #[test]
    fn a_preview_reaches_the_device_without_touching_the_file() {
        let folder = Folder::new("preview");
        let (store, connection) = SettingsStore::open(folder.file(), device());
        for percent in [90, 80, 70] {
            let settings = DeviceSettings {
                brightness: Brightness::new(percent).unwrap(),
                ..DeviceSettings::default()
            };
            store.preview(settings);
            assert_eq!(*connection.device_settings().borrow(), settings);
        }
        assert!(!folder.0.join("config").exists());

        store.apply(changed()).unwrap();
        assert_eq!(folder.file().load().device, changed());
    }

    #[test]
    fn settings_survive_a_restart_of_the_tray_app() {
        let folder = Folder::new("restart");
        let (store, connection) = SettingsStore::open(folder.file(), device());
        store.apply(changed()).unwrap();
        drop((store, connection));

        let (restarted, connection) = SettingsStore::open(folder.file(), device());
        assert_eq!(restarted.current(), changed());
        assert_eq!(*connection.device_settings().borrow(), changed());
    }

    #[test]
    fn changes_from_several_threads_leave_the_file_as_the_last_one_applied() {
        let folder = Folder::new("threads");
        let (store, connection) = SettingsStore::open(folder.file(), device());
        std::thread::scope(|scope| {
            for percent in [20, 40, 60, 80, 100] {
                let store = &store;
                scope.spawn(move || {
                    for _ in 0..20 {
                        let settings = DeviceSettings {
                            brightness: Brightness::new(percent).unwrap(),
                            ..DeviceSettings::default()
                        };
                        store.apply(settings).unwrap();
                    }
                });
            }
        });
        assert_eq!(folder.file().load().device, store.current());
        assert_eq!(*connection.device_settings().borrow(), store.current());
    }

    #[test]
    fn a_failed_save_still_applies_the_change_and_reports_the_error() {
        let folder = Folder::new("unsaveable");
        // A file where the folder for the settings should be: saving cannot
        // make the folder.
        let blocked = folder.0.join("blocked");
        std::fs::write(&blocked, b"not a folder").unwrap();
        let file = SettingsFile::new(blocked.join("settings.json"));
        let (store, connection) = SettingsStore::open(file, device());

        assert!(store.apply(changed()).is_err());
        assert_eq!(store.current(), changed());
        assert_eq!(*connection.device_settings().borrow(), changed());
    }

    #[test]
    fn update_checks_start_on() {
        let folder = Folder::new("checks-default");
        let (store, _connection) = SettingsStore::open(folder.file(), device());
        assert!(store.check_updates());
    }

    #[test]
    fn turning_update_checks_off_survives_a_restart_and_leaves_the_device_settings_alone() {
        let folder = Folder::new("checks-off");
        let (store, connection) = SettingsStore::open(folder.file(), device());
        store.apply(changed()).unwrap();
        store.set_check_updates(false).unwrap();
        assert!(!store.check_updates());
        assert_eq!(*connection.device_settings().borrow(), changed());
        drop((store, connection));

        let (restarted, connection) = SettingsStore::open(folder.file(), device());
        assert!(!restarted.check_updates());
        assert_eq!(restarted.current(), changed());
        assert_eq!(*connection.device_settings().borrow(), changed());
    }

    #[test]
    fn a_device_settings_change_keeps_the_update_checks_setting_in_the_file() {
        let folder = Folder::new("checks-kept");
        let (store, _connection) = SettingsStore::open(folder.file(), device());
        store.set_check_updates(false).unwrap();

        store.apply(changed()).unwrap();

        let saved = folder.file().load();
        assert!(!saved.check_updates);
        assert_eq!(saved.device, changed());
    }

    #[test]
    fn a_preview_still_unsaved_is_not_saved_by_a_change_of_the_update_checks() {
        let folder = Folder::new("checks-preview");
        let (store, _connection) = SettingsStore::open(folder.file(), device());

        store.preview(changed());
        store.set_check_updates(false).unwrap();

        assert_eq!(store.current(), changed());
        assert_eq!(folder.file().load().device, DeviceSettings::default());
    }

    #[test]
    fn a_failed_save_of_update_checks_still_applies_them_and_reports_the_error() {
        let folder = Folder::new("checks-unsaveable");
        let blocked = folder.0.join("blocked");
        std::fs::write(&blocked, b"not a folder").unwrap();
        let file = SettingsFile::new(blocked.join("settings.json"));
        let (store, _connection) = SettingsStore::open(file, device());

        assert!(store.set_check_updates(false).is_err());
        assert!(!store.check_updates());
    }
}
