//! Seam 1 harness: a recording stand-in for the Device app on the Device
//! daemon's local socket, and sessions run in a task of their own. The
//! Device daemon itself and the paused-clock helpers are in `test-support`.

use protocol::local::{AppMessage, DaemonMessage};
use protocol::{
    Backlight, DeviceSettings, InputAction, MessageReader, MessageWriter, SoftwareVersion,
};
use std::net::SocketAddr;
use test_support::PATIENCE;
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tray_core::clock::FakeClock;
use tray_core::media::FakeMediaSource;
use tray_core::volume::FakeVolumeControl;
use tray_core::{Session, SessionError};

/// Runs `session` in a task of its own with Now Playing from `media`, a fake
/// Volume, the computer's real time at UTC and the default settings, until it
/// ends.
#[allow(
    dead_code,
    reason = "each test file compiles this module, not all of them use it"
)]
pub fn spawn_session(
    session: Session,
    media: FakeMediaSource,
) -> JoinHandle<Result<(), SessionError>> {
    tokio::spawn(async move {
        session
            .run(
                &media,
                &FakeVolumeControl::default(),
                &FakeClock::default(),
                watch::channel(DeviceSettings::default()).1,
            )
            .await
    })
}

/// Runs `session` in a task of its own with Now Playing from `media`, the
/// Volume from `volume` and the computer's clock from `clock`, and the
/// default settings, until it ends.
#[allow(
    dead_code,
    reason = "each test file compiles this module, not all of them use it"
)]
pub fn spawn_session_with(
    session: Session,
    media: FakeMediaSource,
    volume: FakeVolumeControl,
    clock: FakeClock,
) -> JoinHandle<Result<(), SessionError>> {
    tokio::spawn(async move {
        session
            .run(
                &media,
                &volume,
                &clock,
                watch::channel(DeviceSettings::default()).1,
            )
            .await
    })
}

/// Runs `session` in a task of its own with the settings from `settings`, until
/// it ends, and otherwise as [`spawn_session`].
#[allow(
    dead_code,
    reason = "each test file compiles this module, not all of them use it"
)]
pub fn spawn_session_with_settings(
    session: Session,
    settings: watch::Receiver<DeviceSettings>,
) -> JoinHandle<Result<(), SessionError>> {
    tokio::spawn(async move {
        session
            .run(
                &FakeMediaSource::new(),
                &FakeVolumeControl::default(),
                &FakeClock::default(),
                settings,
            )
            .await
    })
}

/// Stands in for the Device app: connects to the Device daemon's local socket,
/// records every message it receives and sends input actions on request.
pub struct RecordingDeviceApp {
    reader: MessageReader<OwnedReadHalf, DaemonMessage>,
    writer: MessageWriter<OwnedWriteHalf, AppMessage>,
    received: Vec<DaemonMessage>,
}

impl RecordingDeviceApp {
    pub async fn connect(app_address: SocketAddr) -> Self {
        let (read, write) = TcpStream::connect(app_address).await.unwrap().into_split();
        Self {
            reader: MessageReader::new(read),
            writer: MessageWriter::new(write),
            received: Vec::new(),
        }
    }

    /// Sends `action` as the Device app does when the user asks for it.
    #[allow(
        dead_code,
        reason = "each test file compiles this module, not all of them use it"
    )]
    pub async fn send(&mut self, action: InputAction) {
        self.writer.send(&AppMessage::Input(action)).await.unwrap();
    }

    /// Sends `version` as the Device app does when it starts.
    #[allow(
        dead_code,
        reason = "each test file compiles this module, not all of them use it"
    )]
    pub async fn report_version(&mut self, version: SoftwareVersion) {
        self.writer
            .send(&AppMessage::Version(version))
            .await
            .unwrap();
    }

    /// Sends `backlight` as the Device app does when its choice changes.
    #[allow(
        dead_code,
        reason = "each test file compiles this module, not all of them use it"
    )]
    pub async fn report_backlight(&mut self, backlight: Backlight) {
        self.writer
            .send(&AppMessage::Backlight(backlight))
            .await
            .unwrap();
    }

    /// Waits until `expected` arrives, failing the test after [`PATIENCE`].
    /// The match and everything received before it are used up, so a later
    /// call only sees newer messages.
    #[allow(
        dead_code,
        reason = "each test file compiles this module, not all of them use it"
    )]
    pub async fn wait_for(&mut self, expected: &DaemonMessage) {
        let found = tokio::time::timeout(PATIENCE, async {
            loop {
                if let Some(index) = self.received.iter().position(|m| m == expected) {
                    self.received.drain(..=index);
                    return;
                }
                let message = self
                    .reader
                    .recv()
                    .await
                    .unwrap()
                    .expect("the Device daemon closed the local socket");
                self.received.push(message);
            }
        })
        .await;
        assert!(
            found.is_ok(),
            "expected {expected:?}, received only {:?}",
            self.received
        );
    }

    /// Waits until a message `matches`, failing the test after [`PATIENCE`],
    /// and returns it. Only the match is used up; messages received before
    /// it stay for later calls.
    #[allow(
        dead_code,
        reason = "each test file compiles this module, not all of them use it"
    )]
    pub async fn wait_until(
        &mut self,
        what: &str,
        matches: impl Fn(&DaemonMessage) -> bool,
    ) -> DaemonMessage {
        let found = tokio::time::timeout(PATIENCE, async {
            loop {
                if let Some(index) = self.received.iter().position(&matches) {
                    return self.received.remove(index);
                }
                let message = self
                    .reader
                    .recv()
                    .await
                    .unwrap()
                    .expect("the Device daemon closed the local socket");
                self.received.push(message);
            }
        })
        .await;
        match found {
            Ok(message) => message,
            Err(_) => panic!("expected {what}, received only {:?}", self.received),
        }
    }

    /// Waits until the Device daemon closes the local socket, failing the test
    /// after [`PATIENCE`]. Messages still arriving before that are recorded.
    #[allow(
        dead_code,
        reason = "each test file compiles this module, not all of them use it"
    )]
    pub async fn wait_until_closed(&mut self) {
        let closed = tokio::time::timeout(PATIENCE, async {
            while let Ok(Some(message)) = self.reader.recv().await {
                self.received.push(message);
            }
        })
        .await;
        assert!(closed.is_ok(), "the local socket is still open");
    }
}
