//! The Device daemon applies the backlight the Device app chooses, and guards
//! it (ADR-0004, ADR-0006): when it starts, and whenever the Device app link
//! ends, the screen is on at the brightness of the settings, so a Device app
//! that crashed or hung with the screen dark cannot strand the Device.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use protocol::local::{AppMessage, DaemonMessage};
use protocol::{
    Backlight, Brightness, DeviceMessage, DeviceSettings, Handshake, MessageReader, MessageWriter,
    SoftwareVersion, TrayMessage,
};
use std::net::SocketAddr;
use std::sync::Arc;
use test_support::{
    BacklightLog, PATIENCE, RecordingBacklight, recording_backlight,
    start_device_daemon_with_backlight,
};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

fn on(percent: u8) -> Backlight {
    Backlight::On(Brightness::new(percent).unwrap())
}

async fn daemon_with_recorder() -> (test_support::RunningDaemon, BacklightLog) {
    let (output, log) = recording_backlight();
    let output: Arc<RecordingBacklight> = output;
    (start_device_daemon_with_backlight(output).await, log)
}

/// Stands in for the Device app.
struct DeviceApp {
    writer: MessageWriter<OwnedWriteHalf, AppMessage>,
    // Read for the Device daemon's word on the settings.
    reader: MessageReader<OwnedReadHalf, DaemonMessage>,
}

impl DeviceApp {
    async fn connect(app_address: SocketAddr) -> Self {
        let (read, write) = TcpStream::connect(app_address).await.unwrap().into_split();
        Self {
            writer: MessageWriter::new(write),
            reader: MessageReader::new(read),
        }
    }

    /// Waits until the Device daemon hands over settings, which it keeps
    /// from the moment it has them.
    async fn settings_arrive(&mut self) {
        tokio::time::timeout(PATIENCE, async {
            while !matches!(
                self.reader.recv().await.unwrap().unwrap(),
                DaemonMessage::Settings(_)
            ) {}
        })
        .await
        .expect("no settings reached the Device app");
    }

    async fn choose(&mut self, backlight: Backlight) {
        self.writer
            .send(&AppMessage::Backlight(backlight))
            .await
            .unwrap();
    }
}

/// Stands in for the Tray app: completes the Handshake and sends `settings`.
async fn tray_app_sends(
    tray_address: SocketAddr,
    settings: DeviceSettings,
) -> (
    MessageReader<OwnedReadHalf, DeviceMessage>,
    MessageWriter<OwnedWriteHalf, TrayMessage>,
) {
    let (read, write) = TcpStream::connect(tray_address).await.unwrap().into_split();
    let mut reader = MessageReader::new(read);
    let mut writer = MessageWriter::new(write);
    Handshake::current(SoftwareVersion::new(0, 1, 0))
        .exchange(&mut reader, &mut writer)
        .await
        .unwrap();
    writer.send(&TrayMessage::Settings(settings)).await.unwrap();
    (reader, writer)
}

fn settings_at(percent: u8) -> DeviceSettings {
    DeviceSettings {
        brightness: Brightness::new(percent).unwrap(),
        ..DeviceSettings::default()
    }
}

#[tokio::test]
async fn a_device_daemon_that_starts_turns_the_screen_on_at_the_default_brightness() {
    let (_daemon, mut log) = daemon_with_recorder().await;

    assert_eq!(log.next().await, on(100));
}

#[tokio::test]
async fn the_device_daemon_applies_what_the_device_app_chooses() {
    let (daemon, mut log) = daemon_with_recorder().await;
    assert_eq!(log.next().await, on(100));
    let mut app = DeviceApp::connect(daemon.app_address).await;

    app.choose(on(20)).await;
    assert_eq!(log.next().await, on(20));
    app.choose(Backlight::Off).await;
    assert_eq!(log.next().await, Backlight::Off);
}

#[tokio::test]
async fn a_device_app_that_ends_with_the_screen_off_does_not_leave_it_dark() {
    let (daemon, mut log) = daemon_with_recorder().await;
    assert_eq!(log.next().await, on(100));
    let mut app = DeviceApp::connect(daemon.app_address).await;
    app.choose(Backlight::Off).await;
    assert_eq!(log.next().await, Backlight::Off);

    drop(app);

    assert_eq!(log.next().await, on(100));
}

#[tokio::test]
async fn the_screen_comes_back_at_the_brightness_of_the_settings() {
    let (daemon, mut log) = daemon_with_recorder().await;
    assert_eq!(log.next().await, on(100));
    let _tray_app = tray_app_sends(daemon.tray_address, settings_at(60)).await;
    let mut app = DeviceApp::connect(daemon.app_address).await;
    app.settings_arrive().await;
    app.choose(Backlight::Off).await;
    assert_eq!(log.next().await, Backlight::Off);

    drop(app);

    assert_eq!(log.next().await, on(60));
}

#[tokio::test]
async fn a_new_device_app_replacing_a_dark_one_starts_from_the_restored_screen() {
    let (daemon, mut log) = daemon_with_recorder().await;
    assert_eq!(log.next().await, on(100));
    let mut first = DeviceApp::connect(daemon.app_address).await;
    first.choose(Backlight::Off).await;
    assert_eq!(log.next().await, Backlight::Off);

    // The Device app restarts: its replacement connects before the daemon
    // has noticed the first one is gone.
    let _second = DeviceApp::connect(daemon.app_address).await;

    assert_eq!(log.next().await, on(100));
}
