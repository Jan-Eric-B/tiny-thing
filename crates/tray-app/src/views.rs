//! What the settings window sees: the data transfer objects of the Tauri
//! commands. Pure, so they are tested without a window.

use protocol::{BrightnessError, MinutesError, RefusedReason, RollbackReason};
use serde::{Deserialize, Serialize};
use tray_core::app_update::{AppUpdateProgress, UpdateFailure};
use tray_core::guidance::Guidance;
use tray_core::settings::{
    Brightness, DeviceSettings, DimDelay, DimWhenIdle, ScreenOff, ScreenOffDelay,
};
use tray_core::usb::OldFirmware;
use tray_core::{ConnectionState, DeviceInfo};

/// The lowest Device brightness the settings window offers, in percent.
pub const MIN_BRIGHTNESS: u8 = 10;
/// The highest Device brightness, in percent.
pub const MAX_BRIGHTNESS: u8 = 100;
/// The step of the brightness slider, in percent.
pub const BRIGHTNESS_STEP: u8 = 5;
/// The brightness the Device starts with, in percent.
pub const DEFAULT_BRIGHTNESS: u8 = 100;
/// The brightness when dimmed when idle, in percent.
pub const DEFAULT_DIM_BRIGHTNESS: u8 = 20;
/// The default delay before dimming when idle, in minutes.
pub const DEFAULT_DIM_MINUTES: u16 = 5;
/// The default delay before the screen goes off, in minutes.
pub const DEFAULT_SCREEN_OFF_MINUTES: u16 = 30;
/// The shortest delay before dimming when idle, in minutes.
pub const MIN_DIM_MINUTES: u16 = 1;
/// The longest delay before dimming when idle, in minutes.
pub const MAX_DIM_MINUTES: u16 = 60;
/// The shortest delay before the screen goes off, in minutes.
pub const MIN_SCREEN_OFF_MINUTES: u16 = 5;
/// The longest delay before the screen goes off, in minutes.
pub const MAX_SCREEN_OFF_MINUTES: u16 = 240;

/// The state of the connection to the Device, as the settings window shows
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionView {
    NoLink,
    Link,
    Connected,
}

impl From<ConnectionState> for ConnectionView {
    fn from(state: ConnectionState) -> Self {
        match state {
            ConnectionState::NoLink => Self::NoLink,
            ConnectionState::Link(_) => Self::Link,
            ConnectionState::Connected => Self::Connected,
        }
    }
}

/// What the Device reported about itself; a field is `None` until known.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfoView {
    pub daemon_version: Option<String>,
    pub app_version: Option<String>,
    pub os_version: Option<String>,
    /// The Slot the Device booted from.
    pub slot: Option<String>,
    /// What to say about the last App update when it failed ("App update to
    /// 0.3.0 failed (crashed), kept 0.2.0"); `None` when there is nothing to
    /// say.
    pub app_update: Option<String>,
}

/// Everything the settings window shows about the Device, live.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusView {
    pub connection: ConnectionView,
    pub device: DeviceInfoView,
    /// What to do next about the Car Thing that is plugged in, when there is
    /// one that needs it.
    pub guidance: Option<GuidanceView>,
    /// Shown while the computer sees no Car Thing at all and there is no
    /// guidance: stock firmware is invisible on USB, so the way out is
    /// recovery mode.
    pub not_seen_hint: Option<GuidanceView>,
}

/// Which step [`GuidanceView`] is at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum GuidanceKindView {
    EnterRecoveryMode,
    Flash,
}

/// One step of a guidance: what to do, and a command or address to copy for
/// it, shown as text to select (there is no clipboard).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepView {
    pub text: String,
    pub code: Option<String>,
}

/// The words of a guidance: a title, paragraphs before the numbered steps,
/// the steps, and paragraphs after them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuidanceView {
    pub kind: GuidanceKindView,
    pub title: String,
    pub text: Vec<String>,
    pub steps: Vec<StepView>,
    pub notes: Vec<String>,
}

fn step(text: &str) -> StepView {
    StepView {
        text: text.to_owned(),
        code: None,
    }
}

fn step_with_code(text: &str, code: &str) -> StepView {
    StepView {
        text: text.to_owned(),
        code: Some(code.to_owned()),
    }
}

/// How to put a Car Thing into recovery mode, the state in which it takes a
/// Flash.
fn recovery_mode_steps() -> Vec<StepView> {
    vec![
        step("Unplug the Car Thing from the computer."),
        step("Hold buttons 1 and 4 on the Car Thing and plug the cable in while you hold them."),
        step("Let go after a few seconds. The screen stays dark in recovery mode; that is right."),
        step("This window then shows how to flash it."),
    ]
}

/// The hint for a Car Thing the computer does not see: a Car Thing with
/// Spotify's stock firmware does not show up on USB at all.
pub fn not_seen_hint() -> GuidanceView {
    GuidanceView {
        kind: GuidanceKindView::EnterRecoveryMode,
        title: "Car Thing not seen?".to_owned(),
        text: vec![
            "A Car Thing with Spotify's stock firmware is invisible on USB, so TinyThing cannot tell it from no Car Thing at all. To set it up, put it into recovery mode:".to_owned(),
        ],
        steps: recovery_mode_steps(),
        notes: Vec::new(),
    }
}

impl From<&Guidance> for GuidanceView {
    fn from(guidance: &Guidance) -> Self {
        match guidance {
            Guidance::EnterRecoveryMode { firmware } => Self {
                kind: GuidanceKindView::EnterRecoveryMode,
                title: "Put the Car Thing into recovery mode".to_owned(),
                text: vec![
                    format!("{}, not TinyThing OS.", firmware_words(*firmware)),
                    "A Flash writes TinyThing OS to it, and only works while the Car Thing is in recovery mode.".to_owned(),
                ],
                steps: recovery_mode_steps(),
                notes: Vec::new(),
            },
            Guidance::Flash {
                flashthing_version: version,
                flashthing_sha256: sha256,
            } => Self {
                kind: GuidanceKindView::Flash,
                title: "Flash TinyThing OS".to_owned(),
                text: vec![
                    "The Car Thing is in recovery mode and ready for a Flash.".to_owned(),
                    "A Flash replaces the Car Thing's stock firmware, which cannot be brought back to life. A Flash can always be repeated from recovery mode. Keeping a backup of the env partition first is optional; the README describes how.".to_owned(),
                ],
                steps: vec![
                    step_with_code(
                        &format!("Download flashthing-cli {version} for Windows:"),
                        &format!("https://github.com/JoeyEamigh/flashthing/releases/download/v{version}/flashthing-cli-windows-x86_64.exe"),
                    ),
                    step_with_code(
                        &format!("Check in PowerShell that its SHA-256 is {sha256}:"),
                        r"Get-FileHash -Algorithm SHA256 .\flashthing-cli-windows-x86_64.exe",
                    ),
                    step("Once per computer, bind the WinUSB driver to the Car Thing with Zadig (zadig.akeo.ie): run it as administrator, choose Options > List All Devices, pick the entry with the USB ID 1B8E C003, choose WinUSB as the driver and click Replace Driver (or Install Driver)."),
                    step_with_code(
                        "Flash it in PowerShell, in the folder of the tool, while the Car Thing is still in recovery mode, with the TinyThing OS image zip in place of <image zip>. Do not touch the cable until it ends:",
                        r".\flashthing-cli-windows-x86_64.exe <image zip>",
                    ),
                    step("It worked when the last line of its output is done! The tool exits with code 0 even when the Flash failed, so read that line (failed to flash device: ... means it failed)."),
                    step("Unplug the Car Thing and plug it in again normally, without holding any button. It then connects by itself."),
                ],
                notes: vec![
                    "If the tool stops with a device-not-found or access error after the Car Thing restarted, bind WinUSB to the new entry in Zadig the same way (List All Devices, an entry with USB ID 1B8E, or 1B8E C003 without WinUSB) and run the command again.".to_owned(),
                ],
            },
        }
    }
}

/// What the Car Thing runs, in the words of the guidance.
fn firmware_words(firmware: OldFirmware) -> &'static str {
    match firmware {
        OldFirmware::ThingLabs => "This Car Thing runs Thing Labs (DeskThing) firmware",
        OldFirmware::AdbGadget => {
            "This Car Thing runs firmware with the ADB gadget of superbird-tool"
        }
        OldFirmware::OtherLinux => "This Car Thing runs other Linux firmware",
    }
}

impl From<&DeviceInfo> for DeviceInfoView {
    fn from(info: &DeviceInfo) -> Self {
        Self {
            daemon_version: Some(info.daemon_version.to_string()),
            app_version: info.status.app_version.map(|version| version.to_string()),
            os_version: info.status.update.os.map(|os| os.version.to_string()),
            slot: info.status.update.slot.map(|slot| slot.to_string()),
            app_update: None,
        }
    }
}

/// The Device info line about the App update `progress`: only a failed one
/// has something to say: which version failed and why, and which version the
/// Device kept when it can tell.
fn app_update_line(progress: AppUpdateProgress) -> Option<String> {
    let AppUpdateProgress::Failed {
        version,
        kept,
        reason,
    } = progress
    else {
        return None;
    };
    let why = failure_words(reason);
    Some(match kept {
        Some(kept) => format!("App update to {version} failed ({why}), kept {kept}"),
        None => format!("App update to {version} failed ({why})"),
    })
}

/// Why an App update failed, in the words the Settings window uses (the
/// reasons of a rolled-back trial as the glossary names its steps, the ones of
/// a refusal in plain English).
fn failure_words(reason: UpdateFailure) -> &'static str {
    match reason {
        UpdateFailure::RolledBack(reason) => match reason {
            RollbackReason::Crashed => "crashed",
            RollbackReason::NeverHealthy => "never showed up",
            RollbackReason::WrongVersion => "wrong version",
            RollbackReason::Interrupted => "interrupted",
            RollbackReason::Unknown(_) => "unknown reason",
        },
        UpdateFailure::Refused(reason) => match reason {
            RefusedReason::Malformed => "not a valid package",
            RefusedReason::UntrustedKey => "signing key not trusted",
            RefusedReason::BadSignature => "bad signature",
            RefusedReason::WrongTarget => "built for another kind of Device",
            RefusedReason::LocalProtocol => "Device app and Device daemon do not match",
            RefusedReason::TooLarge => "too large",
            RefusedReason::Damaged => "damaged",
            RefusedReason::FailedBefore => "rolled back before",
            RefusedReason::Busy => "Device busy",
            RefusedReason::OutOfOrder => "sent out of order",
            RefusedReason::Storage => "Device could not store it",
            RefusedReason::Unsupported => "not supported",
            RefusedReason::Unknown(_) => "unknown reason",
        },
    }
}

impl StatusView {
    /// The status while the connection is in `state`, the Device has
    /// reported `device` (`None` without a session: nothing is known then)
    /// and the App update is at `progress` (not shown without a link).
    /// `guidance` is what the plugged-in Car Thing calls for; with none and
    /// without a link the status hints at a Car Thing that is not seen.
    pub fn from_connection(
        state: ConnectionState,
        device: Option<&DeviceInfo>,
        progress: AppUpdateProgress,
        guidance: Option<&Guidance>,
    ) -> Self {
        let mut device = device.map(DeviceInfoView::from).unwrap_or_default();
        if state != ConnectionState::NoLink {
            device.app_update = app_update_line(progress);
        }
        Self {
            connection: state.into(),
            device,
            guidance: guidance.map(GuidanceView::from),
            not_seen_hint: (state == ConnectionState::NoLink && guidance.is_none())
                .then(not_seen_hint),
        }
    }
}

/// Dim when idle: after nothing has played and there has been no input on the
/// Device for `after_minutes`, the screen dims to `brightness_percent`, never
/// above the normal brightness. Input, a song starting or a new Connected
/// wakes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DimWhenIdleView {
    pub enabled: bool,
    pub after_minutes: u16,
    pub brightness_percent: u8,
}

/// Screen off when not Connected: the screen goes fully off after the Device
/// has not been Connected for `after_minutes`. A new Connected or any input
/// wakes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenOffView {
    pub enabled: bool,
    pub after_minutes: u16,
}

/// The settings that affect the Device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    pub brightness_percent: u8,
    pub dim_when_idle: DimWhenIdleView,
    pub screen_off: ScreenOffView,
}

impl Default for SettingsView {
    /// Full brightness; dimming when idle (after 5 minutes, down to 20 %) and
    /// screen off when not Connected (after 30 minutes) are off.
    fn default() -> Self {
        Self {
            brightness_percent: DEFAULT_BRIGHTNESS,
            dim_when_idle: DimWhenIdleView {
                enabled: false,
                after_minutes: DEFAULT_DIM_MINUTES,
                brightness_percent: DEFAULT_DIM_BRIGHTNESS,
            },
            screen_off: ScreenOffView {
                enabled: false,
                after_minutes: DEFAULT_SCREEN_OFF_MINUTES,
            },
        }
    }
}

impl SettingsView {
    /// These settings with every value brought into the range the settings
    /// window offers: brightness to 10 to 100 % in steps of 5 (the dim
    /// brightness also never above the normal brightness), the dim delay to
    /// 1 to 60 minutes and the screen-off delay to 5 to 240 minutes.
    pub fn sanitized(mut self) -> Self {
        self.brightness_percent = sanitize_brightness(self.brightness_percent);
        self.dim_when_idle.brightness_percent =
            sanitize_brightness(self.dim_when_idle.brightness_percent).min(self.brightness_percent);
        self.dim_when_idle.after_minutes = self
            .dim_when_idle
            .after_minutes
            .clamp(MIN_DIM_MINUTES, MAX_DIM_MINUTES);
        self.screen_off.after_minutes = self
            .screen_off
            .after_minutes
            .clamp(MIN_SCREEN_OFF_MINUTES, MAX_SCREEN_OFF_MINUTES);
        self
    }
}

/// Settings the Device cannot hold. Never happens after
/// [`SettingsView::sanitized`]; it is an error rather than a panic so that a
/// mismatch between the two ranges shows up as a failed command.
#[derive(Debug, thiserror::Error)]
pub enum InvalidSettings {
    #[error(transparent)]
    Brightness(#[from] BrightnessError),
    #[error(transparent)]
    Minutes(#[from] MinutesError),
}

/// The settings as the settings window shows them.
pub fn settings_view(settings: &DeviceSettings) -> SettingsView {
    SettingsView {
        brightness_percent: settings.brightness.get(),
        dim_when_idle: DimWhenIdleView {
            enabled: settings.dim_when_idle.enabled,
            after_minutes: settings.dim_when_idle.after.minutes(),
            brightness_percent: settings.dim_when_idle.brightness.get(),
        },
        screen_off: ScreenOffView {
            enabled: settings.screen_off.enabled,
            after_minutes: settings.screen_off.after.minutes(),
        },
    }
}

/// The settings the Device takes from what the settings window sent, after
/// bringing every value into range.
pub fn device_settings(view: SettingsView) -> Result<DeviceSettings, InvalidSettings> {
    let view = view.sanitized();
    Ok(DeviceSettings {
        brightness: Brightness::new(view.brightness_percent)?,
        dim_when_idle: DimWhenIdle {
            enabled: view.dim_when_idle.enabled,
            after: DimDelay::new(view.dim_when_idle.after_minutes)?,
            brightness: Brightness::new(view.dim_when_idle.brightness_percent)?,
        },
        screen_off: ScreenOff {
            enabled: view.screen_off.enabled,
            after: ScreenOffDelay::new(view.screen_off.after_minutes)?,
        },
    })
}

/// `percent` within the brightness range, rounded to the nearest step (up on
/// a tie).
fn sanitize_brightness(percent: u8) -> u8 {
    let clamped = percent.clamp(MIN_BRIGHTNESS, MAX_BRIGHTNESS);
    (clamped + BRIGHTNESS_STEP / 2) / BRIGHTNESS_STEP * BRIGHTNESS_STEP
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use protocol::{ProtocolVersion, RefusedReason, RollbackReason, SoftwareVersion};
    use tray_core::LinkReason;
    use tray_core::app_update::UpdateFailure;
    use tray_core::usb::CarThing;

    fn with_brightness(percent: u8) -> SettingsView {
        SettingsView {
            brightness_percent: percent,
            ..SettingsView::default()
        }
    }

    #[test]
    fn connection_states_map_one_to_one() {
        assert_eq!(
            ConnectionView::from(ConnectionState::NoLink),
            ConnectionView::NoLink
        );
        assert_eq!(
            ConnectionView::from(ConnectionState::Link(LinkReason::Attempting)),
            ConnectionView::Link
        );
        assert_eq!(
            ConnectionView::from(ConnectionState::Connected),
            ConnectionView::Connected
        );
    }

    #[test]
    fn status_serializes_in_camel_case_with_unknown_device_info_as_null() {
        let json = serde_json::to_string(&StatusView::from_connection(
            ConnectionState::Connected,
            None,
            AppUpdateProgress::Idle,
            None,
        ))
        .expect("a status serializes");
        assert_eq!(
            json,
            r#"{"connection":"connected","device":{"daemonVersion":null,"appVersion":null,"osVersion":null,"slot":null,"appUpdate":null},"guidance":null,"notSeenHint":null}"#
        );
    }

    #[test]
    fn settings_deserialize_from_camel_case() {
        let json = r#"{"brightnessPercent":60,"dimWhenIdle":{"enabled":true,"afterMinutes":15,"brightnessPercent":20},"screenOff":{"enabled":false,"afterMinutes":30}}"#;
        let settings: SettingsView = serde_json::from_str(json).expect("settings deserialize");
        assert_eq!(settings.brightness_percent, 60);
        assert!(settings.dim_when_idle.enabled);
        assert_eq!(settings.dim_when_idle.after_minutes, 15);
    }

    #[test]
    fn defaults_are_full_brightness_with_dimming_and_screen_off_off() {
        let settings = SettingsView::default();
        assert_eq!(settings.brightness_percent, 100);
        assert!(!settings.dim_when_idle.enabled);
        assert_eq!(settings.dim_when_idle.after_minutes, 5);
        assert_eq!(settings.dim_when_idle.brightness_percent, 20);
        assert!(!settings.screen_off.enabled);
        assert_eq!(settings.screen_off.after_minutes, 30);
    }

    #[test]
    fn values_on_the_range_boundaries_pass_through_unchanged() {
        for (brightness, dim_brightness, dim_minutes, off_minutes) in
            [(10, 10, 1, 5), (100, 100, 60, 240)]
        {
            let settings = SettingsView {
                brightness_percent: brightness,
                dim_when_idle: DimWhenIdleView {
                    enabled: true,
                    after_minutes: dim_minutes,
                    brightness_percent: dim_brightness,
                },
                screen_off: ScreenOffView {
                    enabled: true,
                    after_minutes: off_minutes,
                },
            };
            assert_eq!(settings.clone().sanitized(), settings);
        }
    }

    #[test]
    fn defaults_are_already_in_range() {
        let defaults = SettingsView::default();
        assert_eq!(defaults.clone().sanitized(), defaults);
    }

    #[test]
    fn brightness_is_clamped_to_10_to_100() {
        assert_eq!(with_brightness(0).sanitized().brightness_percent, 10);
        assert_eq!(with_brightness(5).sanitized().brightness_percent, 10);
        assert_eq!(with_brightness(250).sanitized().brightness_percent, 100);
    }

    #[test]
    fn brightness_is_rounded_to_steps_of_5() {
        assert_eq!(with_brightness(42).sanitized().brightness_percent, 40);
        assert_eq!(with_brightness(43).sanitized().brightness_percent, 45);
        assert_eq!(with_brightness(98).sanitized().brightness_percent, 100);
    }

    #[test]
    fn dim_brightness_uses_the_same_range() {
        let mut settings = SettingsView::default();
        settings.dim_when_idle.brightness_percent = 3;
        assert_eq!(settings.sanitized().dim_when_idle.brightness_percent, 10);
    }

    #[test]
    fn dim_brightness_never_exceeds_the_normal_brightness() {
        let mut settings = with_brightness(30);
        settings.dim_when_idle.brightness_percent = 60;
        assert_eq!(settings.sanitized().dim_when_idle.brightness_percent, 30);
    }

    #[test]
    fn dim_delay_is_clamped_to_1_to_60_minutes() {
        let mut settings = SettingsView::default();
        settings.dim_when_idle.after_minutes = 0;
        assert_eq!(settings.clone().sanitized().dim_when_idle.after_minutes, 1);
        settings.dim_when_idle.after_minutes = 1000;
        assert_eq!(settings.sanitized().dim_when_idle.after_minutes, 60);
    }

    #[test]
    fn screen_off_delay_is_clamped_to_5_to_240_minutes() {
        let mut settings = SettingsView::default();
        settings.screen_off.after_minutes = 1;
        assert_eq!(settings.clone().sanitized().screen_off.after_minutes, 5);
        settings.screen_off.after_minutes = 1000;
        assert_eq!(settings.sanitized().screen_off.after_minutes, 240);
    }

    #[test]
    fn the_defaults_of_the_window_and_the_device_are_the_same() {
        assert_eq!(
            settings_view(&DeviceSettings::default()),
            SettingsView::default()
        );
        assert_eq!(
            device_settings(SettingsView::default()).unwrap(),
            DeviceSettings::default()
        );
    }

    #[test]
    fn settings_survive_the_round_trip_through_the_window() {
        let view = SettingsView {
            brightness_percent: 60,
            dim_when_idle: DimWhenIdleView {
                enabled: true,
                after_minutes: 15,
                brightness_percent: 25,
            },
            screen_off: ScreenOffView {
                enabled: true,
                after_minutes: 90,
            },
        };
        let settings = device_settings(view.clone()).unwrap();
        assert_eq!(settings.brightness.get(), 60);
        assert_eq!(settings.dim_when_idle.after.minutes(), 15);
        assert_eq!(settings.screen_off.after.minutes(), 90);
        assert_eq!(settings_view(&settings), view);
    }

    #[test]
    fn values_out_of_range_are_brought_into_range_on_the_way_to_the_device() {
        let mut view = with_brightness(3);
        view.screen_off.after_minutes = 1000;
        let settings = device_settings(view).unwrap();
        assert_eq!(settings.brightness.get(), 10);
        assert_eq!(settings.screen_off.after.minutes(), 240);
    }

    #[test]
    fn what_the_device_reported_shows_in_the_status() {
        use protocol::{DeviceStatus, Slot};
        let info = DeviceInfo {
            daemon_version: SoftwareVersion::new(0, 3, 1),
            status: DeviceStatus {
                app_version: Some(SoftwareVersion::new(0, 3, 2)),
                update: protocol::UpdateStatus {
                    slot: Some(Slot::B),
                    ..protocol::UpdateStatus::default()
                },
            },
        };
        let status = StatusView::from_connection(
            ConnectionState::Connected,
            Some(&info),
            AppUpdateProgress::Idle,
            None,
        );
        assert_eq!(status.connection, ConnectionView::Connected);
        assert_eq!(status.device.daemon_version.as_deref(), Some("0.3.1"));
        assert_eq!(status.device.app_version.as_deref(), Some("0.3.2"));
        assert_eq!(status.device.os_version, None);
        assert_eq!(status.device.slot.as_deref(), Some("B"));
        assert_eq!(status.device.app_update, None);
    }

    /// The words every piece of guidance is checked against: the pinned
    /// flashthing-cli and the Car Thing's states as the user meets them.
    const SHA256: &str = "9791ab9d1493dbc1e9376dc286a17cee929a6cd99dea0ed1515b16bc6c8f8e32";

    fn flash_guidance() -> Guidance {
        Guidance::for_car_thing(CarThing::RecoveryMode).unwrap()
    }

    fn old_firmware_guidance(firmware: OldFirmware) -> Guidance {
        Guidance::for_car_thing(CarThing::OldFirmware(firmware)).unwrap()
    }

    /// Everything a view says, as one text.
    fn all_words(view: &GuidanceView) -> String {
        let mut words = vec![view.title.clone()];
        words.extend(view.text.iter().cloned());
        for step in &view.steps {
            words.push(step.text.clone());
            words.extend(step.code.clone());
        }
        words.extend(view.notes.iter().cloned());
        words.join("\n")
    }

    #[test]
    fn old_firmware_guidance_tells_how_to_enter_recovery_mode() {
        let view = GuidanceView::from(&old_firmware_guidance(OldFirmware::ThingLabs));
        assert_eq!(view.kind, GuidanceKindView::EnterRecoveryMode);
        let words = all_words(&view);
        assert!(words.contains("recovery mode"), "{words}");
        assert!(words.contains("buttons 1 and 4"), "{words}");
        assert!(words.contains("dark"), "{words}");
        assert!(view.steps.iter().all(|step| step.code.is_none()));
    }

    #[test]
    fn each_old_firmware_is_named_in_its_own_words() {
        let intro = |firmware| GuidanceView::from(&old_firmware_guidance(firmware)).text;
        let thing_labs = intro(OldFirmware::ThingLabs);
        let adb_gadget = intro(OldFirmware::AdbGadget);
        let other = intro(OldFirmware::OtherLinux);
        assert_ne!(thing_labs, adb_gadget);
        assert_ne!(thing_labs, other);
        assert_ne!(adb_gadget, other);
        assert!(thing_labs[0].contains("Thing Labs"), "{thing_labs:?}");
    }

    #[test]
    fn recovery_mode_guidance_gives_the_backup_note_and_the_flash_steps_for_windows() {
        let view = GuidanceView::from(&flash_guidance());
        assert_eq!(view.kind, GuidanceKindView::Flash);
        let words = all_words(&view);
        // The backup note: honest about what a Flash does.
        assert!(words.contains("cannot be brought back to life"), "{words}");
        assert!(words.contains("can always be repeated"), "{words}");
        assert!(words.contains("optional"), "{words}");
        assert!(words.contains("README"), "{words}");
        // flashthing-cli for Windows, pinned and checkable.
        assert!(words.contains("flashthing-cli 0.6.0"), "{words}");
        let codes: Vec<&str> = view
            .steps
            .iter()
            .filter_map(|step| step.code.as_deref())
            .collect();
        assert!(codes.contains(
            &"https://github.com/JoeyEamigh/flashthing/releases/download/v0.6.0/flashthing-cli-windows-x86_64.exe"
        ));
        assert!(words.contains(SHA256), "{words}");
        // The driver, once, with Zadig.
        assert!(words.contains("Zadig"), "{words}");
        assert!(words.contains("WinUSB"), "{words}");
        assert!(words.contains("1B8E C003"), "{words}");
        // The command, as text to select, and how to read the result.
        assert!(codes.contains(&r".\flashthing-cli-windows-x86_64.exe <image zip>"));
        assert!(words.contains("done!"), "{words}");
        assert!(words.contains("exit"), "{words}");
        assert!(words.contains("plug it in again"), "{words}");
    }

    #[test]
    fn the_flash_steps_follow_the_version_and_hash_the_core_pins() {
        let guidance = Guidance::Flash {
            flashthing_version: "9.9.9",
            flashthing_sha256: "abc",
        };
        let words = all_words(&GuidanceView::from(&guidance));
        assert!(words.contains("flashthing-cli 9.9.9"), "{words}");
        assert!(words.contains("/download/v9.9.9/"), "{words}");
        assert!(words.contains("abc"), "{words}");
        assert!(!words.contains(SHA256), "{words}");
    }

    #[test]
    fn guidance_uses_the_glossary_term_recovery_mode_only() {
        for guidance in [
            old_firmware_guidance(OldFirmware::ThingLabs),
            old_firmware_guidance(OldFirmware::AdbGadget),
            old_firmware_guidance(OldFirmware::OtherLinux),
            flash_guidance(),
        ] {
            let words = all_words(&GuidanceView::from(&guidance)).to_lowercase();
            for avoided in ["usb mode", "burn mode", "maskrom"] {
                assert!(!words.contains(avoided), "{avoided}: {words}");
            }
        }
        let words = all_words(&not_seen_hint()).to_lowercase();
        assert!(!words.contains("usb mode"), "{words}");
    }

    #[test]
    fn the_hint_for_a_car_thing_not_seen_explains_stock_firmware_and_recovery_mode() {
        let hint = not_seen_hint();
        assert_eq!(hint.title, "Car Thing not seen?");
        let words = all_words(&hint);
        assert!(words.contains("stock firmware"), "{words}");
        assert!(words.contains("buttons 1 and 4"), "{words}");
    }

    #[test]
    fn guidance_serializes_in_camel_case() {
        let json = serde_json::to_value(GuidanceView::from(&old_firmware_guidance(
            OldFirmware::OtherLinux,
        )))
        .unwrap();
        assert_eq!(json["kind"], "enterRecoveryMode");
        assert!(json["title"].is_string());
        assert!(json["text"].is_array());
        assert!(json["steps"][0]["text"].is_string());
        assert!(json["steps"][0]["code"].is_null());
        assert!(json["notes"].is_array());
        assert_eq!(
            serde_json::to_value(GuidanceView::from(&flash_guidance())).unwrap()["kind"],
            "flash"
        );
    }

    #[test]
    fn the_status_carries_the_guidance_there_is() {
        let guidance = flash_guidance();
        let status = StatusView::from_connection(
            ConnectionState::NoLink,
            None,
            AppUpdateProgress::Idle,
            Some(&guidance),
        );
        assert_eq!(status.guidance, Some(GuidanceView::from(&guidance)));
        // Guidance is not the hint for a Car Thing that is not seen.
        assert_eq!(status.not_seen_hint, None);
    }

    #[test]
    fn without_a_link_and_without_guidance_the_status_hints_at_a_car_thing_not_seen() {
        let status = StatusView::from_connection(
            ConnectionState::NoLink,
            None,
            AppUpdateProgress::Idle,
            None,
        );
        assert_eq!(status.guidance, None);
        assert_eq!(status.not_seen_hint, Some(not_seen_hint()));
    }

    #[test]
    fn with_a_link_there_is_no_hint_for_a_car_thing_not_seen() {
        for state in [
            ConnectionState::Link(LinkReason::Attempting),
            ConnectionState::Connected,
        ] {
            let status = StatusView::from_connection(state, None, AppUpdateProgress::Idle, None);
            assert_eq!(status.not_seen_hint, None, "{state:?}");
        }
    }

    fn failed(kept: Option<SoftwareVersion>) -> AppUpdateProgress {
        AppUpdateProgress::Failed {
            version: SoftwareVersion::new(0, 3, 0),
            kept,
            reason: UpdateFailure::RolledBack(RollbackReason::Crashed),
        }
    }

    fn app_update_shown(state: ConnectionState, progress: AppUpdateProgress) -> Option<String> {
        StatusView::from_connection(state, None, progress, None)
            .device
            .app_update
    }

    #[test]
    fn a_failed_app_update_says_which_device_app_was_kept() {
        assert_eq!(
            app_update_shown(
                ConnectionState::Connected,
                failed(Some(SoftwareVersion::new(0, 2, 0)))
            )
            .as_deref(),
            Some("App update to 0.3.0 failed (crashed), kept 0.2.0")
        );
    }

    #[test]
    fn a_failed_app_update_of_a_device_that_cannot_tell_its_device_app_says_only_that_it_failed() {
        assert_eq!(
            app_update_shown(ConnectionState::Connected, failed(None)).as_deref(),
            Some("App update to 0.3.0 failed (crashed)")
        );
    }

    #[test]
    fn every_reason_an_app_update_fails_reads_as_plain_words() {
        let failed_with = |reason| {
            app_update_shown(
                ConnectionState::Connected,
                AppUpdateProgress::Failed {
                    version: SoftwareVersion::new(0, 3, 0),
                    kept: Some(SoftwareVersion::new(0, 2, 0)),
                    reason,
                },
            )
            .unwrap()
        };
        for (reason, words) in [
            (
                UpdateFailure::RolledBack(RollbackReason::Crashed),
                "crashed",
            ),
            (
                UpdateFailure::RolledBack(RollbackReason::NeverHealthy),
                "never showed up",
            ),
            (
                UpdateFailure::RolledBack(RollbackReason::WrongVersion),
                "wrong version",
            ),
            (
                UpdateFailure::RolledBack(RollbackReason::Interrupted),
                "interrupted",
            ),
            (
                UpdateFailure::RolledBack(RollbackReason::Unknown(99)),
                "unknown reason",
            ),
            (
                UpdateFailure::Refused(RefusedReason::Malformed),
                "not a valid package",
            ),
            (
                UpdateFailure::Refused(RefusedReason::UntrustedKey),
                "signing key not trusted",
            ),
            (
                UpdateFailure::Refused(RefusedReason::BadSignature),
                "bad signature",
            ),
            (
                UpdateFailure::Refused(RefusedReason::WrongTarget),
                "built for another kind of Device",
            ),
            (
                UpdateFailure::Refused(RefusedReason::LocalProtocol),
                "Device app and Device daemon do not match",
            ),
            (UpdateFailure::Refused(RefusedReason::TooLarge), "too large"),
            (UpdateFailure::Refused(RefusedReason::Damaged), "damaged"),
            (
                UpdateFailure::Refused(RefusedReason::FailedBefore),
                "rolled back before",
            ),
            (UpdateFailure::Refused(RefusedReason::Busy), "Device busy"),
            (
                UpdateFailure::Refused(RefusedReason::OutOfOrder),
                "sent out of order",
            ),
            (
                UpdateFailure::Refused(RefusedReason::Storage),
                "Device could not store it",
            ),
            (
                UpdateFailure::Refused(RefusedReason::Unsupported),
                "not supported",
            ),
            (
                UpdateFailure::Refused(RefusedReason::Unknown(99)),
                "unknown reason",
            ),
        ] {
            assert_eq!(
                failed_with(reason),
                format!("App update to 0.3.0 failed ({words}), kept 0.2.0"),
                "{reason:?}"
            );
        }
    }

    #[test]
    fn the_failure_shows_over_the_update_channel_too() {
        let state = ConnectionState::Link(LinkReason::UpdateChannel {
            device_protocol: ProtocolVersion(99),
            device_version: SoftwareVersion::new(9, 0, 0),
        });
        assert!(app_update_shown(state, failed(None)).is_some());
    }

    #[test]
    fn an_app_update_that_did_not_fail_has_no_line() {
        let sending = AppUpdateProgress::Sending {
            version: SoftwareVersion::new(0, 3, 0),
            percent: protocol::Percent::MIN,
        };
        let done = AppUpdateProgress::Done {
            version: SoftwareVersion::new(0, 3, 0),
        };
        for progress in [AppUpdateProgress::Idle, sending, done] {
            assert_eq!(app_update_shown(ConnectionState::Connected, progress), None);
        }
    }

    #[test]
    fn without_a_link_nothing_is_said_about_the_app_update() {
        assert_eq!(
            app_update_shown(ConnectionState::NoLink, failed(None)),
            None
        );
    }
}
