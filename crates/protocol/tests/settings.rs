//! The settings that affect the Device, and the status the Device reports back,
//! as they travel: every value is range-checked when it is made and when it is
//! read from a message, as a Percent is.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use protocol::local::{AppMessage, DaemonMessage};
use protocol::{
    Backlight, Brightness, BrightnessError, DeviceMessage, DeviceSettings, DeviceStatus, DimDelay,
    DimWhenIdle, MessageReader, MessageWriter, MinutesError, OsIdentity, Percent, ScreenOff,
    ScreenOffDelay, Slot, SoftwareVersion, Stepped, SteppedError, TrayMessage, UpdateStatus,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fmt::Debug;
use std::time::Duration;

fn brightness(percent: u8) -> Brightness {
    Brightness::new(percent).unwrap()
}

/// Settings with every value away from its default.
fn customised() -> DeviceSettings {
    DeviceSettings {
        brightness: brightness(60),
        dim_when_idle: DimWhenIdle {
            enabled: true,
            after: DimDelay::new(15).unwrap(),
            brightness: brightness(25),
        },
        screen_off: ScreenOff {
            enabled: true,
            after: ScreenOffDelay::new(90).unwrap(),
        },
    }
}

/// `value` sent through one pair of framed reader and writer.
async fn round_trip<Out, In>(value: &Out) -> In
where
    Out: Serialize + Debug,
    In: DeserializeOwned + Debug,
{
    let (near, far) = tokio::io::duplex(4096);
    let (_, near_write) = tokio::io::split(near);
    let (far_read, _) = tokio::io::split(far);
    let mut writer = MessageWriter::<_, Out>::new(near_write);
    let mut reader = MessageReader::<_, In>::new(far_read);
    writer.send(value).await.unwrap();
    reader.recv().await.unwrap().unwrap()
}

/// The bytes postcard makes of `value`.
fn bytes<T: Serialize>(value: &T) -> Vec<u8> {
    postcard::to_stdvec(value).unwrap()
}

#[test]
fn both_rules_are_off_by_default_at_full_brightness() {
    let settings = DeviceSettings::default();

    assert_eq!(settings.brightness, Brightness::MAX);
    assert!(!settings.dim_when_idle.enabled);
    assert!(!settings.screen_off.enabled);
}

#[test]
fn the_defaults_are_the_ones_the_settings_window_offers() {
    let settings = DeviceSettings::default();

    assert_eq!(settings.dim_when_idle.after.minutes(), 5);
    assert_eq!(settings.dim_when_idle.brightness.get(), 20);
    assert_eq!(settings.screen_off.after.minutes(), 30);
}

#[test]
fn brightness_is_10_to_100_percent_in_steps_of_5() {
    assert_eq!(Brightness::MIN.get(), 10);
    assert_eq!(Brightness::MAX.get(), 100);
    for percent in (10..=100).step_by(5) {
        assert_eq!(brightness(percent).get(), percent);
    }
    for percent in [0, 5, 9, 11, 12, 99, 101, 105, 255] {
        assert!(
            Brightness::new(percent).is_err(),
            "{percent} % is not a brightness"
        );
    }
    assert_eq!(
        Brightness::new(42),
        Err(BrightnessError(SteppedError {
            value: 42,
            min: 10,
            max: 100,
            step: 5
        }))
    );
}

#[test]
fn a_brightness_is_a_percentage() {
    assert_eq!(brightness(65).percent(), Percent::try_from(65).unwrap());
}

#[test]
fn the_delays_hold_whole_minutes_within_their_range() {
    assert_eq!(DimDelay::new(1).unwrap().minutes(), 1);
    assert_eq!(DimDelay::new(60).unwrap().minutes(), 60);
    assert_eq!(ScreenOffDelay::new(5).unwrap().minutes(), 5);
    assert_eq!(ScreenOffDelay::new(240).unwrap().minutes(), 240);

    assert_eq!(
        DimDelay::new(0),
        Err(MinutesError {
            value: 0,
            min: 1,
            max: 60,
            step: 1
        })
    );
    assert!(DimDelay::new(61).is_err());
    assert!(ScreenOffDelay::new(4).is_err());
    assert!(ScreenOffDelay::new(241).is_err());
}

#[test]
fn a_delay_is_its_minutes_as_a_duration() {
    assert_eq!(
        ScreenOffDelay::new(90).unwrap().duration(),
        Duration::from_secs(90 * 60)
    );
}

#[test]
fn the_dim_brightness_is_never_above_the_normal_brightness() {
    let mut settings = customised();
    settings.brightness = brightness(30);
    settings.dim_when_idle.brightness = brightness(60);
    assert_eq!(settings.dim_brightness(), brightness(30));

    settings.brightness = brightness(100);
    assert_eq!(settings.dim_brightness(), brightness(60));
}

#[tokio::test]
async fn settings_survive_the_trip_to_the_device_daemon_and_on_to_the_device_app() {
    let settings = customised();

    let at_daemon: TrayMessage = round_trip(&TrayMessage::Settings(settings)).await;
    let at_app: DaemonMessage = round_trip(&DaemonMessage::Settings(settings)).await;

    assert_eq!(at_daemon, TrayMessage::Settings(settings));
    assert_eq!(at_app, DaemonMessage::Settings(settings));
}

#[tokio::test]
async fn the_default_settings_survive_the_trip() {
    let message = TrayMessage::Settings(DeviceSettings::default());

    assert_eq!(round_trip::<_, TrayMessage>(&message).await, message);
}

#[tokio::test]
async fn device_status_survives_the_trip_with_every_field_known_or_not() {
    let unknown = DeviceMessage::Status(DeviceStatus::default());
    let known = DeviceMessage::Status(DeviceStatus {
        app_version: Some(SoftwareVersion::new(0, 3, 1)),
        update: UpdateStatus {
            os: Some(OsIdentity {
                version: SoftwareVersion::new(1, 2, 3),
                sha256: None,
                image: protocol::ImageKind::Dev,
            }),
            slot: Some(Slot::B),
            ..UpdateStatus::default()
        },
    });

    assert_eq!(round_trip::<_, DeviceMessage>(&unknown).await, unknown);
    assert_eq!(round_trip::<_, DeviceMessage>(&known).await, known);
}

#[tokio::test]
async fn what_the_device_app_reports_survives_the_trip() {
    let version = AppMessage::Version(SoftwareVersion::new(0, 3, 1));
    let dim = AppMessage::Backlight(Backlight::On(brightness(20)));
    let off = AppMessage::Backlight(Backlight::Off);

    assert_eq!(round_trip::<_, AppMessage>(&version).await, version);
    assert_eq!(round_trip::<_, AppMessage>(&dim).await, dim);
    assert_eq!(round_trip::<_, AppMessage>(&off).await, off);
}

#[test]
fn a_brightness_off_the_steps_fails_to_read() {
    // 42 % is inside the range but between two steps.
    for percent in [42_u8, 5, 0, 101, 255] {
        let read: Result<Brightness, _> = postcard::from_bytes(&bytes(&percent));
        assert!(read.is_err(), "{percent} % was read as a brightness");
    }
    let read: Brightness = postcard::from_bytes(&bytes(&45_u8)).unwrap();
    assert_eq!(read, brightness(45));
}

#[test]
fn a_delay_out_of_its_range_fails_to_read() {
    for minutes in [0_u16, 61, 1000] {
        let read: Result<DimDelay, _> = postcard::from_bytes(&bytes(&minutes));
        assert!(read.is_err(), "{minutes} min was read as a dim delay");
    }
    for minutes in [0_u16, 4, 241] {
        let read: Result<ScreenOffDelay, _> = postcard::from_bytes(&bytes(&minutes));
        assert!(
            read.is_err(),
            "{minutes} min was read as a screen-off delay"
        );
    }
}

#[test]
fn settings_with_a_value_out_of_range_fail_to_read() {
    // The same shape as `DeviceSettings`, with plain numbers.
    #[derive(Serialize)]
    struct Loose {
        brightness: u8,
        dim_enabled: bool,
        dim_after: u16,
        dim_brightness: u8,
        off_enabled: bool,
        off_after: u16,
    }
    let loose = |brightness, dim_after, off_after| Loose {
        brightness,
        dim_enabled: true,
        dim_after,
        dim_brightness: 20,
        off_enabled: true,
        off_after,
    };

    let fine: DeviceSettings = postcard::from_bytes(&bytes(&loose(60, 15, 90))).unwrap();
    assert_eq!(fine.brightness, brightness(60));
    for (brightness, dim, off) in [(61, 15, 90), (60, 0, 90), (60, 15, 4)] {
        let read: Result<DeviceSettings, _> =
            postcard::from_bytes(&bytes(&loose(brightness, dim, off)));
        assert!(
            read.is_err(),
            "settings {brightness} % / {dim} min / {off} min were read"
        );
    }
}

#[test]
fn a_backlight_that_is_on_at_no_brightness_fails_to_read() {
    // `Backlight::On` is variant 0 and carries a Brightness: 0 % (that is
    // `Off`), 101 % and 42 % (between two steps) are none.
    for percent in [0_u8, 101, 42] {
        let read: Result<Backlight, _> = postcard::from_bytes(&[0, percent]);
        assert!(read.is_err(), "On({percent} %) was read");
    }
    let read: Backlight = postcard::from_bytes(&[0, 20]).unwrap();
    assert_eq!(read, Backlight::On(brightness(20)));
}

#[test]
fn a_stepped_value_is_in_range_and_a_whole_number_of_steps_from_the_minimum() {
    type Odd = Stepped<4, 13, 3>;

    for value in [4, 7, 10, 13] {
        assert_eq!(Odd::new(value).unwrap().get(), value);
    }
    // Below, above, and between two steps (also multiples of the step that
    // are not a whole number of steps from the minimum).
    for value in [0, 3, 5, 6, 9, 12, 14, 16, u16::MAX] {
        assert_eq!(
            Odd::new(value),
            Err(SteppedError {
                value,
                min: 4,
                max: 13,
                step: 3
            })
        );
    }
}

#[test]
fn a_stepped_value_off_its_steps_fails_to_read_and_one_on_them_round_trips() {
    type Odd = Stepped<4, 13, 3>;

    assert!(postcard::from_bytes::<Odd>(&bytes(&6_u16)).is_err());
    assert!(postcard::from_bytes::<Odd>(&bytes(&16_u16)).is_err());
    let read: Odd = postcard::from_bytes(&bytes(&Odd::new(10).unwrap())).unwrap();
    assert_eq!(read.get(), 10);
}
