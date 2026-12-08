//! Every message survives the trip through framing and postcard unchanged.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use protocol::local::{AppMessage, DaemonMessage};
use protocol::{
    AppUpdateState, FallbackReason, OsIdentity, OsUpdateState, PackageHead, PackageIdentity,
    RefusedReason, RollbackReason, Sha256Hash, UpdateChunk, UpdatePart, UpdateStatus,
};
use protocol::{
    Artwork, ArtworkId, Backlight, Brightness, Clock, CrashReport, DateText, DeviceMessage,
    DeviceSettings, DeviceStatus, DimDelay, DimWhenIdle, Exchanged, Handshake, HourCycle, Image,
    InputAction, LogsPart, MessageReader, MessageWriter, NowPlaying, Percent, PlaybackRate,
    PlaybackState, Progress, Rgb, RgbPixels, ScreenOff, ScreenOffDelay, Slot, SoftwareVersion,
    TrayMessage, UtcOffset, Volume,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fmt::Debug;
use std::time::Duration;

/// A Clock in the 12-hour cycle with the dates of two days.
fn clock() -> Clock {
    Clock::new(
        Duration::from_millis(1_795_525_530_250),
        UtcOffset::from_seconds(-5 * 3600).unwrap(),
        HourCycle::Twelve {
            am: "AM".to_owned(),
            pm: "PM".to_owned(),
        },
        vec![
            DateText {
                day: 20_781,
                text: "Tuesday, November 24".to_owned(),
            },
            DateText {
                day: 20_782,
                text: "Wednesday, November 25".to_owned(),
            },
        ],
    )
    .unwrap()
}

/// Settings with both rules on and every value away from its default.
fn settings() -> DeviceSettings {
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

fn percent(value: u8) -> Percent {
    Percent::try_from(value).unwrap()
}

fn now_playing(title: &str, artist: &str) -> NowPlaying {
    NowPlaying {
        title: title.to_owned(),
        artist: artist.to_owned(),
        playback: PlaybackState::Playing,
        artwork: Some(ArtworkId(0x0123_4567_89ab_cdef)),
        progress: Some(
            Progress::new(
                Duration::from_millis(83_250),
                Duration::from_secs(331),
                PlaybackRate::NORMAL,
                true,
            )
            .unwrap(),
        ),
    }
}

/// An image of one colour.
fn image(width: u32, height: u32, colour: [u8; 3]) -> Image {
    Image::encode(&RgbPixels {
        width,
        height,
        rgb: colour.repeat((width * height) as usize),
    })
    .unwrap()
}

fn artwork(id: u64) -> Artwork {
    Artwork::new(
        ArtworkId(id),
        image(352, 198, [200, 30, 40]),
        image(800, 480, [20, 3, 4]),
        Rgb {
            r: 255,
            g: 140,
            b: 150,
        },
    )
    .unwrap()
}

/// Every input action. The exhaustive match makes adding an action without
/// listing it here a compile error.
fn all_input_actions() -> Vec<InputAction> {
    fn covered(action: InputAction) {
        match action {
            InputAction::PlayPause
            | InputAction::Previous
            | InputAction::Next
            | InputAction::VolumeUp
            | InputAction::VolumeDown
            | InputAction::Seek(_) => {}
        }
    }
    let actions = vec![
        InputAction::PlayPause,
        InputAction::Previous,
        InputAction::Next,
        InputAction::VolumeUp,
        InputAction::VolumeDown,
        InputAction::Seek(Duration::ZERO),
        InputAction::Seek(Duration::from_nanos(123_456_789_012)),
    ];
    actions.iter().copied().for_each(covered);
    actions
}

/// One sample per variant, plus edge cases. The exhaustive match makes adding a
/// variant without a sample a compile error.
fn tray_message_samples() -> Vec<TrayMessage> {
    fn covered(message: &TrayMessage) {
        match message {
            TrayMessage::NowPlaying(_)
            | TrayMessage::Volume(_)
            | TrayMessage::Artwork(_)
            | TrayMessage::ArtworkUnavailable(_)
            | TrayMessage::Clock(_)
            | TrayMessage::Settings(_)
            | TrayMessage::RequestLogs
            | TrayMessage::Update(_)
            | TrayMessage::Heartbeat => {}
        }
    }
    let samples = vec![
        TrayMessage::NowPlaying(Some(now_playing("Teardrop", "Massive Attack"))),
        TrayMessage::NowPlaying(Some(now_playing("", ""))),
        TrayMessage::NowPlaying(Some(now_playing(
            "Sigur Rós - Hoppípolla \u{1F3B5}",
            "日本語のアーティスト",
        ))),
        TrayMessage::NowPlaying(Some(now_playing(&"long ".repeat(10_000), "x"))),
        TrayMessage::NowPlaying(Some(NowPlaying {
            playback: PlaybackState::Paused,
            ..now_playing("Teardrop", "Massive Attack")
        })),
        TrayMessage::NowPlaying(Some(NowPlaying {
            artwork: None,
            ..now_playing("Teardrop", "Massive Attack")
        })),
        TrayMessage::NowPlaying(Some(NowPlaying {
            progress: None,
            ..now_playing("Radio 1", "")
        })),
        TrayMessage::NowPlaying(Some(NowPlaying {
            progress: Some(
                Progress::new(
                    Duration::ZERO,
                    Duration::from_secs(10 * 3600),
                    PlaybackRate::from_f64(1.5).unwrap(),
                    false,
                )
                .unwrap(),
            ),
            ..now_playing("Lecture 3", "")
        })),
        TrayMessage::NowPlaying(None),
        TrayMessage::Artwork(artwork(1)),
        TrayMessage::Artwork(artwork(u64::MAX)),
        TrayMessage::ArtworkUnavailable(ArtworkId(3)),
        TrayMessage::Volume(Some(Volume {
            level: percent(0),
            muted: false,
        })),
        TrayMessage::Volume(Some(Volume {
            level: percent(100),
            muted: true,
        })),
        TrayMessage::Volume(None),
        TrayMessage::Clock(clock()),
        TrayMessage::Clock(
            Clock::new(
                Duration::ZERO,
                UtcOffset::UTC,
                HourCycle::TwentyFour,
                Vec::new(),
            )
            .unwrap(),
        ),
        TrayMessage::Settings(settings()),
        TrayMessage::Settings(DeviceSettings::default()),
        TrayMessage::RequestLogs,
        TrayMessage::Update(UpdatePart::BeginApp(
            PackageHead::new(b"TTAPP\0\0\x01 signed head".to_vec()).unwrap(),
        )),
        TrayMessage::Update(UpdatePart::BeginOs(
            PackageHead::new(vec![0xA5; 64 * 1024]).unwrap(),
        )),
        TrayMessage::Update(UpdatePart::Chunk(
            UpdateChunk::new(vec![0x7F; 64 * 1024]).unwrap(),
        )),
        TrayMessage::Update(UpdatePart::Chunk(UpdateChunk::new(Vec::new()).unwrap())),
        TrayMessage::Update(UpdatePart::End),
        TrayMessage::Heartbeat,
    ];
    samples.iter().for_each(covered);
    samples
}

fn device_message_samples() -> Vec<DeviceMessage> {
    fn covered(message: &DeviceMessage) {
        match message {
            DeviceMessage::Input(_)
            | DeviceMessage::MissingArtwork(_)
            | DeviceMessage::Status(_)
            | DeviceMessage::Logs(_)
            | DeviceMessage::Heartbeat => {}
        }
    }
    let mut samples: Vec<DeviceMessage> = all_input_actions()
        .into_iter()
        .map(DeviceMessage::Input)
        .collect();
    samples.push(DeviceMessage::MissingArtwork(ArtworkId(42)));
    samples.push(DeviceMessage::Status(DeviceStatus::default()));
    let known = UpdateStatus {
        installed_app: Some(PackageIdentity {
            version: SoftwareVersion::new(0, 3, 1),
            sha256: Sha256Hash([0xC3; 32]),
        }),
        os: Some(OsIdentity {
            version: SoftwareVersion::new(1, 2, 3),
            sha256: Some(Sha256Hash([0x3C; 32])),
            image: protocol::ImageKind::Release,
        }),
        slot: Some(Slot::B),
        begins: 70_000,
        ..UpdateStatus::default()
    };
    let new = PackageIdentity {
        version: SoftwareVersion::new(0, 4, 0),
        sha256: Sha256Hash([0x4A; 32]),
    };
    let app_updates = [
        AppUpdateState::Idle,
        AppUpdateState::Receiving,
        AppUpdateState::Trial { app: new },
        AppUpdateState::Refused {
            reason: RefusedReason::BadSignature,
            app: None,
        },
        AppUpdateState::Refused {
            reason: RefusedReason::FailedBefore,
            app: Some(new),
        },
        AppUpdateState::Refused {
            reason: RefusedReason::Unknown(250),
            app: None,
        },
        AppUpdateState::RolledBack {
            app: new,
            reason: RollbackReason::Crashed,
        },
    ];
    let os_updates = [
        OsUpdateState::Receiving,
        OsUpdateState::Installed { os: new },
        OsUpdateState::Trial { os: new },
        OsUpdateState::Confirmed { os: new },
        OsUpdateState::Refused {
            reason: RefusedReason::Unsupported,
            os: None,
        },
        OsUpdateState::Refused {
            reason: RefusedReason::Damaged,
            os: Some(new),
        },
        OsUpdateState::FellBack {
            os: new,
            reason: FallbackReason::NeverConfirmed,
        },
    ];
    let statuses = app_updates
        .into_iter()
        .map(|app_update| UpdateStatus {
            app_update,
            ..known
        })
        .chain(os_updates.into_iter().map(|os_update| UpdateStatus {
            os_update,
            os: Some(OsIdentity {
                version: SoftwareVersion::new(1, 0, 0),
                sha256: None,
                image: protocol::ImageKind::NotStated,
            }),
            ..known
        }));
    for update in statuses {
        samples.push(DeviceMessage::Status(DeviceStatus {
            app_version: Some(SoftwareVersion::new(0, 3, 1)),
            update,
        }));
    }
    samples.push(DeviceMessage::Logs(LogsPart::Text(String::new())));
    samples.push(DeviceMessage::Logs(LogsPart::Text(
        "2026-11-29T10:00:00Z  INFO device_daemon: listening\n[app] up\n".to_owned(),
    )));
    samples.push(DeviceMessage::Logs(LogsPart::Crash(
        CrashReport::new(
            "crash-1764410000-00-device-app.txt",
            "panicked at src/main.rs:1:1:\nboom\n",
        )
        .unwrap(),
    )));
    samples.push(DeviceMessage::Logs(LogsPart::Crash(
        CrashReport::new("crash-1764410100-00-device-daemon.txt", "").unwrap(),
    )));
    samples.push(DeviceMessage::Logs(LogsPart::End));
    samples.push(DeviceMessage::Heartbeat);
    samples.iter().for_each(covered);
    samples
}

fn daemon_message_samples() -> Vec<DaemonMessage> {
    fn covered(message: &DaemonMessage) {
        match message {
            DaemonMessage::NowPlaying(_)
            | DaemonMessage::Volume(_)
            | DaemonMessage::Artwork(_)
            | DaemonMessage::ArtworkUnavailable(_)
            | DaemonMessage::Connected(_)
            | DaemonMessage::Clock(_)
            | DaemonMessage::Settings(_) => {}
        }
    }
    let samples = vec![
        DaemonMessage::NowPlaying(Some(now_playing("Windowlicker", "Aphex Twin"))),
        DaemonMessage::NowPlaying(Some(NowPlaying {
            playback: PlaybackState::Paused,
            ..now_playing("Windowlicker", "Aphex Twin")
        })),
        DaemonMessage::NowPlaying(None),
        DaemonMessage::Artwork(artwork(7)),
        DaemonMessage::ArtworkUnavailable(ArtworkId(8)),
        DaemonMessage::Volume(Some(Volume {
            level: percent(42),
            muted: true,
        })),
        DaemonMessage::Volume(None),
        DaemonMessage::Connected(true),
        DaemonMessage::Connected(false),
        DaemonMessage::Clock(clock()),
        DaemonMessage::Settings(settings()),
    ];
    samples.iter().for_each(covered);
    samples
}

fn app_message_samples() -> Vec<AppMessage> {
    fn covered(message: &AppMessage) {
        match message {
            AppMessage::Input(_)
            | AppMessage::Version(_)
            | AppMessage::Backlight(_)
            | AppMessage::Log(_)
            | AppMessage::Drawn => {}
        }
    }
    let mut samples: Vec<AppMessage> = all_input_actions()
        .into_iter()
        .map(AppMessage::Input)
        .collect();
    samples.push(AppMessage::Version(SoftwareVersion::new(0, 3, 1)));
    samples.push(AppMessage::Backlight(Backlight::On(
        Brightness::new(20).unwrap(),
    )));
    samples.push(AppMessage::Backlight(Backlight::Off));
    samples.push(AppMessage::Log(
        "2026-11-29T10:00:00Z  WARN device_app: no Artwork".to_owned(),
    ));
    samples.push(AppMessage::Log(String::new()));
    samples.push(AppMessage::Drawn);
    samples.iter().for_each(covered);
    samples
}

async fn assert_round_trip<M>(samples: Vec<M>)
where
    M: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let (near, far) = tokio::io::duplex(64 * 1024);
    let mut writer = MessageWriter::<_, M>::new(near);
    let mut reader = MessageReader::<_, M>::new(far);

    let send_all = async {
        for message in &samples {
            writer.send(message).await.unwrap();
        }
        // Closing the stream ends the receiving loop.
        drop(writer);
    };
    let receive_all = async {
        let mut received = Vec::new();
        while let Some(message) = reader.recv().await.unwrap() {
            received.push(message);
        }
        received
    };

    let ((), received) = tokio::join!(send_all, receive_all);
    assert_eq!(received, samples);
}

#[tokio::test]
async fn tray_messages_round_trip() {
    assert_round_trip(tray_message_samples()).await;
}

#[tokio::test]
async fn device_messages_round_trip() {
    assert_round_trip(device_message_samples()).await;
}

#[tokio::test]
async fn daemon_messages_round_trip() {
    assert_round_trip(daemon_message_samples()).await;
}

#[tokio::test]
async fn app_messages_round_trip() {
    assert_round_trip(app_message_samples()).await;
}

#[tokio::test]
async fn both_sides_learn_the_other_sides_handshake() {
    let tray = Handshake::current(SoftwareVersion::new(1, 2, 3));
    let device = Handshake::current(SoftwareVersion::new(4, 5, 6));
    let (tray_stream, device_stream) = tokio::io::duplex(1024);
    let (tray_read, tray_write) = tokio::io::split(tray_stream);
    let (device_read, device_write) = tokio::io::split(device_stream);
    let mut tray_reader = MessageReader::<_, DeviceMessage>::new(tray_read);
    let mut tray_writer = MessageWriter::<_, TrayMessage>::new(tray_write);
    let mut device_reader = MessageReader::<_, TrayMessage>::new(device_read);
    let mut device_writer = MessageWriter::<_, DeviceMessage>::new(device_write);

    let (seen_by_tray, seen_by_device) = tokio::join!(
        tray.exchange(&mut tray_reader, &mut tray_writer),
        device.exchange(&mut device_reader, &mut device_writer),
    );

    assert_eq!(seen_by_tray.unwrap(), Exchanged::Session(device));
    assert_eq!(seen_by_device.unwrap(), Exchanged::Session(tray));
}

#[test]
fn software_version_displays_as_major_minor_patch() {
    assert_eq!(SoftwareVersion::new(0, 12, 345).to_string(), "0.12.345");
}

#[test]
fn every_percent_survives_the_trip_through_postcard() {
    for value in 0..=100 {
        let level = percent(value);
        let bytes = postcard::to_allocvec(&level).unwrap();
        assert_eq!(postcard::from_bytes::<Percent>(&bytes).unwrap(), level);
    }
}

#[test]
fn a_percent_above_100_is_rejected() {
    assert!(Percent::try_from(101).is_err());
    assert!(Percent::try_from(u8::MAX).is_err());
}

#[test]
fn a_volume_level_above_100_from_the_wire_is_rejected() {
    /// `Volume` as a peer without the 0-100 check would encode it.
    #[derive(Serialize)]
    struct UncheckedVolume {
        level: u8,
        muted: bool,
    }
    let encode = |level| {
        postcard::to_allocvec(&UncheckedVolume {
            level,
            muted: false,
        })
        .unwrap()
    };

    assert_eq!(
        postcard::from_bytes::<Volume>(&encode(100)).unwrap(),
        Volume {
            level: percent(100),
            muted: false,
        },
    );
    assert!(postcard::from_bytes::<Volume>(&encode(101)).is_err());
}
