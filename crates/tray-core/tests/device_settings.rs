//! Seam 1: the settings that affect the Device travel from the Tray core
//! through the Device daemon to the Device app: right after the Clock following
//! every Handshake, and again on every change. The Device daemon keeps them
//! across Tray app connections, as it keeps the Clock.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

mod support;

use protocol::local::DaemonMessage;
use protocol::{
    Brightness, DeviceMessage, DeviceSettings, DimDelay, DimWhenIdle, Handshake, MessageReader,
    MessageWriter, ScreenOff, ScreenOffDelay, SoftwareVersion, TrayMessage,
};
use std::net::SocketAddr;
use support::{RecordingDeviceApp, spawn_session_with_settings};
use test_support::{PATIENCE, RunningDaemon, start_device_daemon};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tray_core::Session;
use tray_core::clock::FakeClock;
use tray_core::media::FakeMediaSource;
use tray_core::volume::FakeVolumeControl;

fn with_brightness(percent: u8) -> DeviceSettings {
    DeviceSettings {
        brightness: Brightness::new(percent).unwrap(),
        ..DeviceSettings::default()
    }
}

/// Both rules on, with delays and a dim brightness away from the defaults.
fn with_both_rules() -> DeviceSettings {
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

/// A Device daemon with a recording Device app, and a Tray core session that
/// takes its settings from the returned sender.
async fn connected(
    settings: DeviceSettings,
) -> (
    RunningDaemon,
    RecordingDeviceApp,
    watch::Sender<DeviceSettings>,
) {
    let daemon = start_device_daemon().await;
    let device_app = RecordingDeviceApp::connect(daemon.app_address).await;
    let (sender, receiver) = watch::channel(settings);
    let session = Session::connect(daemon.tray_address).await.unwrap();
    spawn_session_with_settings(session, receiver);
    (daemon, device_app, sender)
}

#[tokio::test]
async fn brightness_set_on_the_computer_reaches_the_device_app() {
    let (_daemon, mut device_app, _settings) = connected(with_brightness(60)).await;

    device_app
        .wait_for(&DaemonMessage::Settings(with_brightness(60)))
        .await;
}

#[tokio::test]
async fn the_dimming_and_screen_off_rules_reach_the_device_app() {
    let (_daemon, mut device_app, _settings) = connected(with_both_rules()).await;

    device_app
        .wait_for(&DaemonMessage::Settings(with_both_rules()))
        .await;
}

#[tokio::test]
async fn a_change_while_connected_reaches_the_device_app() {
    let (_daemon, mut device_app, settings) = connected(with_brightness(60)).await;
    device_app
        .wait_for(&DaemonMessage::Settings(with_brightness(60)))
        .await;

    settings.send_replace(with_both_rules());
    device_app
        .wait_for(&DaemonMessage::Settings(with_both_rules()))
        .await;
    settings.send_replace(with_brightness(30));
    device_app
        .wait_for(&DaemonMessage::Settings(with_brightness(30)))
        .await;
}

#[tokio::test]
async fn settings_are_sent_again_after_every_handshake() {
    let daemon = start_device_daemon().await;
    let mut device_app = RecordingDeviceApp::connect(daemon.app_address).await;
    let (_first_settings, first) = watch::channel(with_brightness(60));
    let first_session = Session::connect(daemon.tray_address).await.unwrap();
    let first_running = spawn_session_with_settings(first_session, first);
    device_app
        .wait_for(&DaemonMessage::Settings(with_brightness(60)))
        .await;
    first_running.abort();

    // The same settings once more, on a new connection: sent again, though
    // nothing changed.
    let (_second_settings, second) = watch::channel(with_brightness(60));
    let second_session = Session::connect(daemon.tray_address).await.unwrap();
    spawn_session_with_settings(second_session, second);

    device_app
        .wait_for(&DaemonMessage::Settings(with_brightness(60)))
        .await;
}

#[tokio::test]
async fn the_device_daemon_keeps_the_settings_for_a_device_app_that_starts_later() {
    let daemon = start_device_daemon().await;
    let (_settings, receiver) = watch::channel(with_brightness(60));
    let session = Session::connect(daemon.tray_address).await.unwrap();
    let running = spawn_session_with_settings(session, receiver);
    // Let the settings arrive at the Device daemon: a first Device app sees
    // them.
    let mut first_app = RecordingDeviceApp::connect(daemon.app_address).await;
    first_app
        .wait_for(&DaemonMessage::Settings(with_brightness(60)))
        .await;

    // The Tray app goes; a Device app that starts afterwards still gets them.
    running.abort();
    let mut later_app = RecordingDeviceApp::connect(daemon.app_address).await;

    later_app
        .wait_for(&DaemonMessage::Settings(with_brightness(60)))
        .await;
}

#[tokio::test]
async fn a_device_app_gets_no_settings_before_a_tray_app_has_sent_any() {
    let daemon = start_device_daemon().await;
    let mut device_app = RecordingDeviceApp::connect(daemon.app_address).await;

    // Connected is the first thing it hears; nothing about settings follows.
    device_app.wait_for(&DaemonMessage::Connected(false)).await;
    let heard = tokio::time::timeout(
        std::time::Duration::from_millis(300),
        device_app.wait_until("settings", |message| {
            matches!(message, DaemonMessage::Settings(_))
        }),
    )
    .await;
    assert!(heard.is_err(), "settings arrived without a Tray app");
}

#[tokio::test]
async fn the_settings_follow_the_clock_in_the_first_messages_after_the_handshake() {
    // A stand-in Device daemon that reads what the Tray core sends.
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let device_address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let session = Session::connect(device_address).await.unwrap();
        let (_settings, receiver) = watch::channel(with_brightness(60));
        session
            .run(
                &FakeMediaSource::new(),
                &FakeVolumeControl::default(),
                &FakeClock::default(),
                receiver,
            )
            .await
    });
    let (stream, _) = listener.accept().await.unwrap();
    let (read, write) = stream.into_split();
    let mut reader = MessageReader::<_, TrayMessage>::new(read);
    let mut writer = MessageWriter::<_, DeviceMessage>::new(write);
    Handshake::current(SoftwareVersion::new(0, 1, 0))
        .exchange(&mut reader, &mut writer)
        .await
        .unwrap();

    let mut next = async || {
        tokio::time::timeout(PATIENCE, reader.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
    };
    let first = next().await;
    let second = next().await;

    assert!(matches!(first, TrayMessage::Clock(_)), "{first:?}");
    assert_eq!(second, TrayMessage::Settings(with_brightness(60)));
}
