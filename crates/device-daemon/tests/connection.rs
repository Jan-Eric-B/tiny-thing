//! The Device daemon's side of a connection that heals itself: it sends a
//! heartbeat every second, ends a Tray app connection that has been silent
//! for 3 seconds, and tells the Device app whether the Device is Connected,
//! so the Device app can say so when it is not.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_daemon::NOT_CONNECTED_HOLD;
use protocol::local::DaemonMessage;
use protocol::{
    DeviceMessage, Handshake, MessageReader, MessageWriter, Percent, SoftwareVersion, TrayMessage,
    Volume,
};
use std::net::SocketAddr;
use std::time::Duration;
use test_support::{PATIENCE, advance_and_settle, keep_clock_still, start_device_daemon};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::time::Instant;

/// Stands in for the Tray app: connects and completes the Handshake, then
/// sends nothing unless told to.
async fn connect_tray_app(
    tray_address: SocketAddr,
) -> (
    MessageReader<OwnedReadHalf, DeviceMessage>,
    MessageWriter<OwnedWriteHalf, TrayMessage>,
) {
    handshake(TcpStream::connect(tray_address).await.unwrap()).await
}

/// Completes the Handshake as the Tray app over `stream`.
async fn handshake(
    stream: TcpStream,
) -> (
    MessageReader<OwnedReadHalf, DeviceMessage>,
    MessageWriter<OwnedWriteHalf, TrayMessage>,
) {
    let (read, write) = stream.into_split();
    let mut reader = MessageReader::new(read);
    let mut writer = MessageWriter::new(write);
    Handshake::current(SoftwareVersion::new(0, 1, 0))
        .exchange(&mut reader, &mut writer)
        .await
        .unwrap();
    (reader, writer)
}

/// Stands in for the Device app.
struct DeviceApp {
    reader: MessageReader<OwnedReadHalf, DaemonMessage>,
    // The Device daemon ends a connection whose Device app stopped sending.
    _writer: OwnedWriteHalf,
}

impl DeviceApp {
    async fn connect(app_address: SocketAddr) -> Self {
        let (read, write) = TcpStream::connect(app_address).await.unwrap().into_split();
        Self {
            reader: MessageReader::new(read),
            _writer: write,
        }
    }

    /// The next word on whether the Device is Connected, failing the test
    /// after [`PATIENCE`]. Other messages are skipped.
    async fn connected(&mut self) -> bool {
        tokio::time::timeout(PATIENCE, async {
            loop {
                let message = self.reader.recv().await.unwrap().unwrap();
                if let DaemonMessage::Connected(connected) = message {
                    return connected;
                }
            }
        })
        .await
        .expect("no word on whether the Device is Connected")
    }
}

#[tokio::test]
async fn the_device_app_learns_whether_the_device_is_connected() {
    let daemon = start_device_daemon().await;
    let (tray_address, app_address) = (daemon.tray_address, daemon.app_address);
    let mut device_app = DeviceApp::connect(app_address).await;
    assert!(
        !device_app.connected().await,
        "Connected before any Tray app"
    );

    let tray_app = connect_tray_app(tray_address).await;
    assert!(
        device_app.connected().await,
        "not Connected after the Handshake"
    );

    drop(tray_app);
    assert!(
        !device_app.connected().await,
        "still Connected after the Tray app left"
    );
}

#[tokio::test]
async fn a_device_app_that_starts_late_learns_that_the_device_is_connected() {
    let daemon = start_device_daemon().await;
    let (tray_address, app_address) = (daemon.tray_address, daemon.app_address);
    let _tray_app = connect_tray_app(tray_address).await;
    let mut first_app = DeviceApp::connect(app_address).await;
    // Once one Device app has heard it, the Device daemon knows it too.
    while !first_app.connected().await {}
    drop(first_app);

    let mut late_app = DeviceApp::connect(app_address).await;

    assert!(late_app.connected().await);
}

#[tokio::test]
async fn the_device_daemon_sends_heartbeats() {
    let daemon = start_device_daemon().await;
    let (tray_address, _app_address) = (daemon.tray_address, daemon.app_address);
    let (mut reader, _writer) = connect_tray_app(tray_address).await;

    // The Device status comes first, at once.
    let first = tokio::time::timeout(PATIENCE, reader.recv())
        .await
        .expect("no Device status")
        .unwrap()
        .unwrap();
    assert!(matches!(first, DeviceMessage::Status(_)), "{first:?}");
    for _ in 0..2 {
        let message = tokio::time::timeout(PATIENCE, reader.recv())
            .await
            .expect("no heartbeat")
            .unwrap()
            .unwrap();
        assert_eq!(message, DeviceMessage::Heartbeat);
    }
}

#[tokio::test(start_paused = true)]
async fn a_tray_app_silent_for_3_s_counts_as_gone() {
    let still = keep_clock_still();
    let daemon = start_device_daemon().await;
    let (tray_address, app_address) = (daemon.tray_address, daemon.app_address);
    let mut device_app = DeviceApp::connect(app_address).await;
    assert!(!device_app.connected().await);
    // A Tray app on a computer that went to sleep: it completed the
    // Handshake, then never sent anything again, and never closed.
    let (mut reader, _writer) = connect_tray_app(tray_address).await;
    assert!(device_app.connected().await);

    // From here the clock runs on by itself whenever nothing else can run.
    let connected_at = Instant::now();
    drop(still);

    // The Device daemon closes the connection after 3 s ...
    let end = tokio::time::timeout(PATIENCE, async {
        while let Ok(Some(_heartbeat)) = reader.recv().await {}
    })
    .await;
    assert!(end.is_ok(), "the connection is still open");
    assert_eq!(connected_at.elapsed(), Duration::from_secs(3));

    // ... and the Device app hears of it once that has lasted the hold.
    assert!(!device_app.connected().await);
    assert_eq!(
        connected_at.elapsed(),
        Duration::from_secs(3) + NOT_CONNECTED_HOLD
    );
}

#[tokio::test(start_paused = true)]
async fn a_tray_app_that_sends_heartbeats_stays_connected() {
    let still = keep_clock_still();
    let daemon = start_device_daemon().await;
    let (tray_address, app_address) = (daemon.tray_address, daemon.app_address);
    let mut device_app = DeviceApp::connect(app_address).await;
    assert!(!device_app.connected().await);
    let (_reader, mut writer) = connect_tray_app(tray_address).await;
    assert!(device_app.connected().await);

    // Each second a heartbeat; the clock moves only between them.
    for _ in 0..10 {
        advance_and_settle(Duration::from_secs(1)).await;
        writer.send(&TrayMessage::Heartbeat).await.unwrap();
    }
    // A last word after the heartbeats, which arrives only if the
    // connection is still up.
    writer.send(&TrayMessage::NowPlaying(None)).await.unwrap();
    let next = tokio::time::timeout(PATIENCE, async {
        loop {
            let message = device_app.reader.recv().await.unwrap().unwrap();
            if matches!(
                message,
                DaemonMessage::Connected(_) | DaemonMessage::NowPlaying(None)
            ) {
                return message;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(next, DaemonMessage::NowPlaying(None));
    drop(still);
}

#[tokio::test]
async fn a_tray_app_connection_that_replaces_another_shows_no_gap() {
    let daemon = start_device_daemon().await;
    let mut device_app = DeviceApp::connect(daemon.app_address).await;
    assert!(!device_app.connected().await);
    let _first = connect_tray_app(daemon.tray_address).await;
    assert!(device_app.connected().await);

    // The Tray app comes back over a new connection, which ends the first
    // one at once, and takes a moment over the Handshake.
    let stream = TcpStream::connect(daemon.tray_address).await.unwrap();
    tokio::time::sleep(NOT_CONNECTED_HOLD / 5).await;
    let (_reader, mut writer) = handshake(stream).await;
    let level = Percent::try_from(42).unwrap();
    writer
        .send(&TrayMessage::Volume(Some(Volume {
            level,
            muted: false,
        })))
        .await
        .unwrap();

    // Until the Volume sent over the new connection arrives, and for twice
    // the hold after it, the Device app hears nothing of not Connected.
    let heard = tokio::time::timeout(PATIENCE, async {
        let mut heard = Vec::new();
        loop {
            let message = device_app.reader.recv().await.unwrap().unwrap();
            let done = matches!(message, DaemonMessage::Volume(Some(_)));
            heard.push(message);
            if done {
                return heard;
            }
        }
    })
    .await
    .expect("the Volume did not arrive");
    assert!(
        !heard.contains(&DaemonMessage::Connected(false)),
        "{heard:?}"
    );
    let later = tokio::time::timeout(NOT_CONNECTED_HOLD * 2, async {
        loop {
            let message = device_app.reader.recv().await.unwrap().unwrap();
            if message == DaemonMessage::Connected(false) {
                return message;
            }
        }
    })
    .await;
    assert!(later.is_err(), "not Connected after the hold");
}
