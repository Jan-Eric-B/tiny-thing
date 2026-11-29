//! The settings that affect the Device are kept in a file the caller names: they
//! survive a restart of the Tray app, a missing file means the defaults, and a
//! file that cannot be read means the defaults too and is kept aside for a
//! look.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use tray_core::settings::{
    Brightness, DeviceSettings, DimDelay, DimWhenIdle, ScreenOff, ScreenOffDelay, SettingsFile,
};

/// A folder of its own under the system's temporary folder, removed when
/// dropped.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("tiny-thing-settings-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn settings_json(&self) -> PathBuf {
        self.0.join("settings.json")
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn customised() -> DeviceSettings {
    DeviceSettings {
        brightness: Brightness::new(60).unwrap(),
        dim_when_idle: DimWhenIdle {
            enabled: true,
            after: DimDelay::new(15).unwrap(),
            brightness: Brightness::new(25).unwrap(),
        },
        screen_off: ScreenOff {
            enabled: true,
            after: ScreenOffDelay::new(90).unwrap(),
        },
    }
}

#[test]
fn both_rules_are_off_by_default() {
    let settings = DeviceSettings::default();

    assert_eq!(settings.brightness, Brightness::MAX);
    assert!(!settings.dim_when_idle.enabled);
    assert!(!settings.screen_off.enabled);
}

#[test]
fn settings_survive_a_restart() {
    let folder = Folder::new("restart");
    SettingsFile::new(folder.settings_json())
        .save(&customised())
        .unwrap();

    // A new Tray app run: a new `SettingsFile` on the same path.
    let loaded = SettingsFile::new(folder.settings_json()).load();

    assert_eq!(loaded, customised());
}

#[test]
fn a_missing_file_gives_the_defaults() {
    let folder = Folder::new("missing");

    let loaded = SettingsFile::new(folder.settings_json()).load();

    assert_eq!(loaded, DeviceSettings::default());
    assert!(
        !folder.path().join("settings.json.bad").exists(),
        "a missing file is not a broken one"
    );
}

#[test]
fn a_file_that_is_not_settings_gives_the_defaults_and_is_kept_aside() {
    let folder = Folder::new("garbage");
    fs::write(folder.settings_json(), "this is not JSON {").unwrap();

    let loaded = SettingsFile::new(folder.settings_json()).load();

    assert_eq!(loaded, DeviceSettings::default());
    assert!(!folder.settings_json().exists());
    assert_eq!(
        fs::read_to_string(folder.path().join("settings.json.bad")).unwrap(),
        "this is not JSON {"
    );
}

#[test]
fn a_file_with_a_value_out_of_range_is_unreadable_too() {
    let folder = Folder::new("range");
    let file = SettingsFile::new(folder.settings_json());
    file.save(&customised()).unwrap();
    // 61 % is not one of the brightness steps.
    let json = fs::read_to_string(folder.settings_json()).unwrap();
    assert!(json.contains("60"), "unexpected file: {json}");
    fs::write(folder.settings_json(), json.replacen("60", "61", 1)).unwrap();

    assert_eq!(file.load(), DeviceSettings::default());
    assert!(folder.path().join("settings.json.bad").exists());
}

#[test]
fn after_a_broken_file_the_next_save_makes_a_good_one() {
    let folder = Folder::new("repair");
    fs::write(folder.settings_json(), "garbage").unwrap();
    let file = SettingsFile::new(folder.settings_json());
    assert_eq!(file.load(), DeviceSettings::default());

    file.save(&customised()).unwrap();

    assert_eq!(file.load(), customised());
    assert!(folder.path().join("settings.json.bad").exists());
}

#[test]
fn saving_again_replaces_the_settings_and_leaves_no_other_file_behind() {
    let folder = Folder::new("replace");
    let file = SettingsFile::new(folder.settings_json());
    file.save(&DeviceSettings::default()).unwrap();

    file.save(&customised()).unwrap();

    assert_eq!(file.load(), customised());
    let names: Vec<_> = fs::read_dir(folder.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, ["settings.json"], "a temporary file stayed behind");
}

#[test]
fn saving_makes_the_folder_if_it_is_not_there_yet() {
    let folder = Folder::new("new-folder");
    let path = folder.path().join("TinyThing").join("settings.json");
    let file = SettingsFile::new(&path);

    file.save(&customised()).unwrap();

    assert_eq!(file.load(), customised());
}

#[test]
fn a_file_that_cannot_be_read_gives_the_defaults_and_stays_where_it_is() {
    let folder = Folder::new("unreadable");
    // A folder where the file should be: reading it fails, but not as
    // "missing" and not as "not settings", so it is not a broken file to
    // move aside (a lock by a virus scanner is the same kind of failure).
    fs::create_dir(folder.settings_json()).unwrap();

    let loaded = SettingsFile::new(folder.settings_json()).load();

    assert_eq!(loaded, DeviceSettings::default());
    assert!(folder.settings_json().is_dir(), "the file was moved");
    assert!(!folder.path().join("settings.json.bad").exists());
}

#[test]
fn a_broken_file_replaces_an_earlier_one_kept_aside() {
    let folder = Folder::new("replace-bad");
    fs::write(folder.path().join("settings.json.bad"), "the first").unwrap();
    fs::write(folder.settings_json(), "the second {").unwrap();

    let loaded = SettingsFile::new(folder.settings_json()).load();

    assert_eq!(loaded, DeviceSettings::default());
    assert_eq!(
        fs::read_to_string(folder.path().join("settings.json.bad")).unwrap(),
        "the second {"
    );
}

#[test]
fn a_file_missing_a_field_loads_with_the_default_for_it() {
    let folder = Folder::new("missing-field");
    let file = SettingsFile::new(folder.settings_json());
    file.save(&customised()).unwrap();
    // As an older Tray app wrote it: without `screen_off`.
    let mut json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(folder.settings_json()).unwrap()).unwrap();
    json.as_object_mut().unwrap().remove("screen_off").unwrap();
    fs::write(folder.settings_json(), json.to_string()).unwrap();

    let loaded = file.load();

    assert_eq!(
        loaded,
        DeviceSettings {
            screen_off: DeviceSettings::default().screen_off,
            ..customised()
        }
    );
    assert!(!folder.path().join("settings.json.bad").exists());
}
