//! The Device's real backlight: `SysfsBacklight` writes what the Device app
//! chose to the files of the display's backlight in sysfs (ticket 12). Run
//! here against a folder that looks like one: `max_brightness` as the
//! hardware reports it, `brightness` and `bl_power` as the daemon leaves them.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_daemon::{BacklightOutput, SysfsBacklight};
use protocol::{Backlight, Brightness};
use std::fs;
use test_support::{TempFolder, capture_logs};

/// The Car Thing's `pwm-backlight`: 160 steps of an interpolated PWM table.
const MAX_BRIGHTNESS: &str = "160\n";

fn on(percent: u8) -> Backlight {
    Backlight::On(Brightness::new(percent).unwrap())
}

/// A backlight folder as the Device's sysfs has it: the screen on at the
/// highest step.
fn backlight_folder() -> TempFolder {
    let folder = TempFolder::new("sysfs-backlight");
    fs::write(folder.path().join("max_brightness"), MAX_BRIGHTNESS).unwrap();
    fs::write(folder.path().join("brightness"), "160\n").unwrap();
    fs::write(folder.path().join("bl_power"), "0\n").unwrap();
    folder
}

fn read(folder: &TempFolder, file: &str) -> String {
    fs::read_to_string(folder.path().join(file)).unwrap()
}

#[test]
fn the_lowest_brightness_is_step_16_of_160() {
    let folder = backlight_folder();

    SysfsBacklight::new(folder.path()).set(on(10));

    assert_eq!(read(&folder, "brightness"), "16");
    assert_eq!(read(&folder, "bl_power"), "0");
}

#[test]
fn full_brightness_is_the_highest_step() {
    let folder = backlight_folder();
    fs::write(folder.path().join("brightness"), "16").unwrap();

    SysfsBacklight::new(folder.path()).set(on(100));

    assert_eq!(read(&folder, "brightness"), "160");
}

#[test]
fn brightness_in_between_is_the_same_share_of_the_steps() {
    let folder = backlight_folder();

    SysfsBacklight::new(folder.path()).set(on(50));

    assert_eq!(read(&folder, "brightness"), "80");
}

#[test]
fn off_powers_the_panel_down_and_leaves_the_brightness() {
    let folder = backlight_folder();

    SysfsBacklight::new(folder.path()).set(Backlight::Off);

    // FB_BLANK_POWERDOWN, not a low duty.
    assert_eq!(read(&folder, "bl_power"), "4");
    assert_eq!(read(&folder, "brightness"), "160\n");
}

#[test]
fn on_after_off_powers_the_panel_up_and_sets_the_brightness() {
    let folder = backlight_folder();
    let backlight = SysfsBacklight::new(folder.path());
    backlight.set(Backlight::Off);

    backlight.set(on(20));

    assert_eq!(read(&folder, "bl_power"), "0");
    assert_eq!(read(&folder, "brightness"), "32");
}

#[test]
fn a_folder_that_cannot_be_written_is_an_error_not_a_panic() {
    // Nothing is there to write to, as on a computer with no such backlight.
    let folder = TempFolder::new("no-sysfs-backlight");
    let backlight = SysfsBacklight::new(folder.path().join("missing"));

    assert!(backlight.try_set(on(50)).is_err());
    assert!(backlight.try_set(Backlight::Off).is_err());

    let logs = capture_logs("warn");
    backlight.set(on(50));
    assert!(
        logs.text().contains("backlight"),
        "the failure is logged: {}",
        logs.text()
    );
}
