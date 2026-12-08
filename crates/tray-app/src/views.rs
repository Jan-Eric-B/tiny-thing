//! What the settings window sees: the data transfer objects of the Tauri
//! commands. Pure, so they are tested without a window.

use crate::guidance_words::{GuidanceView, not_seen_hint};
use protocol::{BrightnessError, FallbackReason, MinutesError, RefusedReason, RollbackReason};
use serde::{Deserialize, Serialize};
use tray_core::app_update::{AppUpdateProgress, UpdateFailure};
use tray_core::guidance::Guidance;
use tray_core::os_update::{OsUpdateFailure, OsUpdateProgress};
use tray_core::settings::{
    Brightness, DeviceSettings, DimDelay, DimWhenIdle, ScreenOff, ScreenOffDelay,
};
use tray_core::usb::CarThing;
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
    /// What to say about the last OS update when it failed ("OS update to
    /// 0.3.0 failed (did not start three times), kept 0.2.0"); `None` when
    /// there is nothing to say.
    pub os_update: Option<String>,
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
    /// Shown while there is no link and the computer sees no Car Thing at
    /// all: stock firmware is invisible on USB, so the way out is recovery
    /// mode. Not while a TinyThing (or a Linux gadget not decided yet) is
    /// plugged in: that one needs no Flash.
    pub not_seen_hint: Option<GuidanceView>,
}

impl From<&DeviceInfo> for DeviceInfoView {
    fn from(info: &DeviceInfo) -> Self {
        Self {
            daemon_version: Some(info.daemon_version.to_string()),
            app_version: info.status.app_version.map(|version| version.to_string()),
            os_version: info.status.update.os.map(|os| os.version.to_string()),
            slot: info.status.update.slot.map(|slot| slot.to_string()),
            app_update: None,
            os_update: None,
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
        UpdateFailure::Refused(reason) => refusal_words(reason),
    }
}

/// Why the Device refused a package, in plain English.
fn refusal_words(reason: RefusedReason) -> &'static str {
    match reason {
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
    }
}

/// The Device info line about the OS update `progress`: only a failed one
/// has something to say, in the shape of [`app_update_line`]. An interrupted
/// one is no failure of the package and says the Tray app sends it again.
fn os_update_line(progress: OsUpdateProgress) -> Option<String> {
    let OsUpdateProgress::Failed {
        version,
        kept,
        reason,
    } = progress
    else {
        return None;
    };
    if reason == OsUpdateFailure::FellBack(FallbackReason::Interrupted) {
        let what = format!(
            "OS update to {version} was interrupted (the Device restarted before it could check it)"
        );
        return Some(match kept {
            Some(kept) => format!("{what}, kept {kept}; it will be sent again"),
            None => format!("{what}; it will be sent again"),
        });
    }
    let why = os_failure_words(reason);
    Some(match kept {
        Some(kept) => format!("OS update to {version} failed ({why}), kept {kept}"),
        None => format!("OS update to {version} failed ({why})"),
    })
}

/// Why an OS update failed, in plain English: the two ways the new Slot gave
/// up as the user sees them, a refusal as for an App update.
fn os_failure_words(reason: OsUpdateFailure) -> &'static str {
    match reason {
        OsUpdateFailure::FellBack(reason) => match reason {
            FallbackReason::NeverConfirmed => "did not start three times",
            FallbackReason::AppUnhealthy => "the Device app did not run on it",
            // Only `os_update_line` shows it, in its own shape.
            FallbackReason::Interrupted => "interrupted",
            FallbackReason::Unknown(_) => "unknown reason",
        },
        // The words for a TinyThing OS, not for a Device app.
        OsUpdateFailure::Refused(RefusedReason::FailedBefore) => "fell back before",
        OsUpdateFailure::Refused(reason) => refusal_words(reason),
    }
}

impl StatusView {
    /// The status while the connection is in `state`, the Device has
    /// reported `device` (`None` without a session: nothing is known then)
    /// and the App update is at `progress` and the OS update at `os_progress`
    /// (neither shown without a link).
    /// `car_thing` is the plugged-in Car Thing, settled; the status carries
    /// the guidance it calls for, and without one and without a link it hints
    /// at a Car Thing that is not seen.
    pub fn from_connection(
        state: ConnectionState,
        device: Option<&DeviceInfo>,
        progress: AppUpdateProgress,
        os_progress: OsUpdateProgress,
        car_thing: Option<CarThing>,
    ) -> Self {
        let mut device = device.map(DeviceInfoView::from).unwrap_or_default();
        if state != ConnectionState::NoLink {
            device.app_update = app_update_line(progress);
            device.os_update = os_update_line(os_progress);
        }
        Self {
            connection: state.into(),
            device,
            guidance: car_thing
                .and_then(Guidance::for_car_thing)
                .map(GuidanceView::from),
            not_seen_hint: (state == ConnectionState::NoLink && car_thing.is_none())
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
    use protocol::{
        FallbackReason, ProtocolVersion, RefusedReason, RollbackReason, SoftwareVersion,
    };
    use tray_core::LinkReason;
    use tray_core::app_update::UpdateFailure;
    use tray_core::os_update::OsUpdateFailure;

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
            OsUpdateProgress::Idle,
            None,
        ))
        .expect("a status serializes");
        assert_eq!(
            json,
            r#"{"connection":"connected","device":{"daemonVersion":null,"appVersion":null,"osVersion":null,"slot":null,"appUpdate":null,"osUpdate":null},"guidance":null,"notSeenHint":null}"#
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
                    os: Some(protocol::OsIdentity {
                        version: SoftwareVersion::new(0, 1, 5),
                        sha256: None,
                    }),
                    slot: Some(Slot::B),
                    ..protocol::UpdateStatus::default()
                },
            },
        };
        let status = StatusView::from_connection(
            ConnectionState::Connected,
            Some(&info),
            AppUpdateProgress::Idle,
            OsUpdateProgress::Idle,
            None,
        );
        assert_eq!(status.connection, ConnectionView::Connected);
        assert_eq!(status.device.daemon_version.as_deref(), Some("0.3.1"));
        assert_eq!(status.device.app_version.as_deref(), Some("0.3.2"));
        assert_eq!(status.device.os_version.as_deref(), Some("0.1.5"));
        assert_eq!(status.device.slot.as_deref(), Some("B"));
        assert_eq!(status.device.app_update, None);
    }

    #[test]
    fn the_status_carries_the_guidance_the_car_thing_calls_for() {
        let status = StatusView::from_connection(
            ConnectionState::NoLink,
            None,
            AppUpdateProgress::Idle,
            OsUpdateProgress::Idle,
            Some(CarThing::RecoveryMode),
        );
        assert_eq!(status.guidance, Some(GuidanceView::from(Guidance::Flash)));
        // Guidance is not the hint for a Car Thing that is not seen.
        assert_eq!(status.not_seen_hint, None);
    }

    #[test]
    fn without_a_link_and_without_a_car_thing_the_status_hints_at_one_not_seen() {
        let status = StatusView::from_connection(
            ConnectionState::NoLink,
            None,
            AppUpdateProgress::Idle,
            OsUpdateProgress::Idle,
            None,
        );
        assert_eq!(status.guidance, None);
        assert_eq!(status.not_seen_hint, Some(not_seen_hint()));
    }

    #[test]
    fn a_tinything_without_a_link_gets_neither_guidance_nor_the_hint() {
        // The hint would invite a Flash of a Device that needs none.
        for car_thing in [CarThing::TinyThing, CarThing::Undecided] {
            let status = StatusView::from_connection(
                ConnectionState::NoLink,
                None,
                AppUpdateProgress::Idle,
                OsUpdateProgress::Idle,
                Some(car_thing),
            );
            assert_eq!(status.guidance, None, "{car_thing:?}");
            assert_eq!(status.not_seen_hint, None, "{car_thing:?}");
        }
    }

    #[test]
    fn with_a_link_there_is_no_hint_for_a_car_thing_not_seen() {
        for state in [
            ConnectionState::Link(LinkReason::Attempting),
            ConnectionState::Connected,
        ] {
            let status = StatusView::from_connection(
                state,
                None,
                AppUpdateProgress::Idle,
                OsUpdateProgress::Idle,
                None,
            );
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
        StatusView::from_connection(state, None, progress, OsUpdateProgress::Idle, None)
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

    fn os_failed(kept: Option<SoftwareVersion>, reason: OsUpdateFailure) -> OsUpdateProgress {
        OsUpdateProgress::Failed {
            version: SoftwareVersion::new(0, 3, 0),
            kept,
            reason,
        }
    }

    fn os_update_shown(state: ConnectionState, progress: OsUpdateProgress) -> Option<String> {
        StatusView::from_connection(state, None, AppUpdateProgress::Idle, progress, None)
            .device
            .os_update
    }

    #[test]
    fn a_failed_os_update_says_which_tinything_os_was_kept() {
        let fell_back = OsUpdateFailure::FellBack(FallbackReason::NeverConfirmed);
        assert_eq!(
            os_update_shown(
                ConnectionState::Connected,
                os_failed(Some(SoftwareVersion::new(0, 2, 0)), fell_back)
            )
            .as_deref(),
            Some("OS update to 0.3.0 failed (did not start three times), kept 0.2.0")
        );
        assert_eq!(
            os_update_shown(ConnectionState::Connected, os_failed(None, fell_back)).as_deref(),
            Some("OS update to 0.3.0 failed (did not start three times)")
        );
    }

    /// Power lost around the switch or the Confirm: the Device booted the old
    /// Slot, and the Tray app sends the package again. Said so, or the second
    /// send is a surprise; and it is no failure of the package.
    #[test]
    fn an_interrupted_os_update_says_it_is_sent_again() {
        let interrupted = OsUpdateFailure::FellBack(FallbackReason::Interrupted);
        assert_eq!(
            os_update_shown(
                ConnectionState::Connected,
                os_failed(Some(SoftwareVersion::new(0, 2, 0)), interrupted)
            )
            .as_deref(),
            Some(
                "OS update to 0.3.0 was interrupted (the Device restarted before it could check it), kept 0.2.0; it will be sent again"
            )
        );
        assert_eq!(
            os_update_shown(ConnectionState::Connected, os_failed(None, interrupted)).as_deref(),
            Some(
                "OS update to 0.3.0 was interrupted (the Device restarted before it could check it); it will be sent again"
            )
        );
    }

    #[test]
    fn every_reason_an_os_update_fails_reads_as_plain_words() {
        for (reason, words) in [
            (
                OsUpdateFailure::FellBack(FallbackReason::NeverConfirmed),
                "did not start three times",
            ),
            (
                OsUpdateFailure::FellBack(FallbackReason::AppUnhealthy),
                "the Device app did not run on it",
            ),
            (
                OsUpdateFailure::FellBack(FallbackReason::Unknown(99)),
                "unknown reason",
            ),
            (
                OsUpdateFailure::Refused(RefusedReason::Malformed),
                "not a valid package",
            ),
            (
                OsUpdateFailure::Refused(RefusedReason::UntrustedKey),
                "signing key not trusted",
            ),
            (
                OsUpdateFailure::Refused(RefusedReason::BadSignature),
                "bad signature",
            ),
            (
                OsUpdateFailure::Refused(RefusedReason::WrongTarget),
                "built for another kind of Device",
            ),
            (
                OsUpdateFailure::Refused(RefusedReason::TooLarge),
                "too large",
            ),
            (OsUpdateFailure::Refused(RefusedReason::Damaged), "damaged"),
            (
                OsUpdateFailure::Refused(RefusedReason::FailedBefore),
                "fell back before",
            ),
            (OsUpdateFailure::Refused(RefusedReason::Busy), "Device busy"),
            (
                OsUpdateFailure::Refused(RefusedReason::OutOfOrder),
                "sent out of order",
            ),
            (
                OsUpdateFailure::Refused(RefusedReason::Storage),
                "Device could not store it",
            ),
            (
                OsUpdateFailure::Refused(RefusedReason::Unsupported),
                "not supported",
            ),
            (
                OsUpdateFailure::Refused(RefusedReason::Unknown(99)),
                "unknown reason",
            ),
        ] {
            assert_eq!(
                os_update_shown(
                    ConnectionState::Connected,
                    os_failed(Some(SoftwareVersion::new(0, 2, 0)), reason)
                ),
                Some(format!("OS update to 0.3.0 failed ({words}), kept 0.2.0")),
                "{reason:?}"
            );
        }
    }

    #[test]
    fn an_os_update_that_did_not_fail_has_no_line() {
        let version = SoftwareVersion::new(0, 3, 0);
        for progress in [
            OsUpdateProgress::Idle,
            OsUpdateProgress::Waiting { version },
            OsUpdateProgress::Sending {
                version,
                percent: protocol::Percent::MIN,
            },
            OsUpdateProgress::Installing { version },
            OsUpdateProgress::Restarting { version },
            OsUpdateProgress::Checking { version },
            OsUpdateProgress::Done { version },
        ] {
            assert_eq!(
                os_update_shown(ConnectionState::Connected, progress),
                None,
                "{progress:?}"
            );
        }
    }

    #[test]
    fn a_failed_os_update_shows_over_the_update_channel_but_not_without_a_link() {
        let fell_back = os_failed(
            None,
            OsUpdateFailure::FellBack(FallbackReason::AppUnhealthy),
        );
        let update_channel = ConnectionState::Link(LinkReason::UpdateChannel {
            device_protocol: ProtocolVersion(99),
            device_version: SoftwareVersion::new(9, 0, 0),
        });
        assert!(os_update_shown(update_channel, fell_back).is_some());
        assert_eq!(os_update_shown(ConnectionState::NoLink, fell_back), None);
    }

    #[test]
    fn app_and_os_update_lines_are_independent() {
        let status = StatusView::from_connection(
            ConnectionState::Connected,
            None,
            failed(None),
            os_failed(None, OsUpdateFailure::Refused(RefusedReason::Damaged)),
            None,
        );
        assert_eq!(
            status.device.app_update.as_deref(),
            Some("App update to 0.3.0 failed (crashed)")
        );
        assert_eq!(
            status.device.os_update.as_deref(),
            Some("OS update to 0.3.0 failed (damaged)")
        );
    }
}
