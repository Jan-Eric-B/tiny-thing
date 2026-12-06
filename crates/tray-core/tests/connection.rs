//! Seam 1: the connection heals itself. The Tray core is in No link while the
//! `LinkWatcher` sees no USB network to the Device, in Link while it does but
//! no session is up, and Connected while a session runs; it drops a session
//! that has been silent for 3 seconds and connects again by itself, whichever
//! side starts first. No state waits for a user.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

mod support;

use protocol::local::DaemonMessage;
use protocol::{Brightness, DeviceSettings};
use protocol::{
    DeviceMessage, Handshake, MessageReader, MessageWriter, ProtocolVersion, SoftwareVersion,
    TrayMessage,
};
use std::net::SocketAddr;
use std::time::Duration;
use support::RecordingDeviceApp;
use test_support::{
    PATIENCE, advance_and_settle, keep_clock_still, start_device_daemon, start_device_daemon_at,
};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::time::Instant;
use tray_core::clock::FakeClock;
use tray_core::link::{FakeLinkWatcher, Link};
use tray_core::media::{FakeMediaSource, NowPlaying, PlaybackState};
use tray_core::volume::FakeVolumeControl;
use tray_core::{Connection, ConnectionState, LinkReason, RETRY_DELAY};

/// Longer than a whole retry: an attempt that fails at once, the delay
/// after it, and the start of the next one.
const LONGER_THAN_A_RETRY: Duration = Duration::from_millis(1_500);

fn teardrop() -> NowPlaying {
    NowPlaying {
        title: "Teardrop".to_owned(),
        artist: "Massive Attack".to_owned(),
        playback: PlaybackState::Playing,
        artwork: None,
        progress: None,
    }
}

fn teardrop_shown() -> DaemonMessage {
    DaemonMessage::NowPlaying(Some(teardrop().to_device(Instant::now())))
}

/// Runs `connection` in the background with `link`, a media source playing
/// "Teardrop" and a fake Volume, and returns its state.
fn run(connection: Connection, link: &FakeLinkWatcher) -> watch::Receiver<ConnectionState> {
    let state = connection.state();
    let link = link.clone();
    let media = FakeMediaSource::new();
    media.set(Some(teardrop()));
    tokio::spawn(async move {
        connection
            .run(
                &link,
                &media,
                &FakeVolumeControl::default(),
                &FakeClock::default(),
            )
            .await;
    });
    state
}

/// A loopback address that nothing listens on yet.
async fn free_address() -> SocketAddr {
    TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap()
        .local_addr()
        .unwrap()
}

/// Fails the test if anything connects to `listener` within `period`.
async fn nobody_connects(listener: &TcpListener, period: Duration) {
    if let Ok(accepted) = tokio::time::timeout(period, listener.accept()).await {
        panic!("a connection attempt: {accepted:?}");
    }
}

/// Waits until the connection is in `expected`, failing the test after
/// [`PATIENCE`].
async fn reaches(state: &mut watch::Receiver<ConnectionState>, expected: ConnectionState) {
    let reached = tokio::time::timeout(PATIENCE, state.wait_for(|state| *state == expected))
        .await
        .is_ok();
    assert!(
        reached,
        "expected {expected:?}, still {:?}",
        *state.borrow()
    );
}

/// A stand-in Device daemon that completes the Handshake of the first
/// connection and then never sends anything, as a Device that hangs or a
/// connection left half-open by a USB unplug.
async fn silent_device() -> SocketAddr {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, write) = stream.into_split();
        let mut reader = MessageReader::<_, TrayMessage>::new(read);
        let mut writer = MessageWriter::<_, DeviceMessage>::new(write);
        Handshake::current(SoftwareVersion::new(0, 1, 0))
            .exchange(&mut reader, &mut writer)
            .await
            .unwrap();
        // Keeps the connection, and the listener, open without a word.
        std::future::pending::<()>().await;
        drop((reader, writer, listener));
    });
    address
}

#[tokio::test(start_paused = true)]
async fn connected_drops_to_link_after_3_s_of_silence() {
    let still = keep_clock_still();
    let device = silent_device().await;
    let mut state = run(
        Connection::new(device, DeviceSettings::default()),
        &FakeLinkWatcher::new(Link::Present),
    );
    reaches(&mut state, ConnectionState::Connected).await;

    // From here the clock runs on by itself whenever nothing else can run.
    let connected_at = Instant::now();
    drop(still);
    reaches(&mut state, ConnectionState::Link(LinkReason::Attempting)).await;

    assert_eq!(connected_at.elapsed(), Duration::from_secs(3));
}

#[tokio::test]
async fn the_tray_core_reconnects_when_the_device_daemon_returns() {
    let daemon = start_device_daemon().await;
    let device = daemon.tray_address;
    let mut state = run(
        Connection::new(device, DeviceSettings::default()),
        &FakeLinkWatcher::new(Link::Present),
    );
    reaches(&mut state, ConnectionState::Connected).await;

    // The Device daemon stops (a crash, a reboot of the Device) ...
    drop(daemon);
    reaches(&mut state, ConnectionState::Link(LinkReason::Attempting)).await;

    // ... and starts again where it was.
    let daemon = start_device_daemon_at(device).await;
    let mut device_app = RecordingDeviceApp::connect(daemon.app_address).await;
    reaches(&mut state, ConnectionState::Connected).await;
    device_app.wait_for(&teardrop_shown()).await;
}

#[tokio::test]
async fn the_tray_core_may_start_before_the_device_daemon() {
    let device = free_address().await;
    let mut state = run(
        Connection::new(device, DeviceSettings::default()),
        &FakeLinkWatcher::new(Link::Present),
    );
    reaches(&mut state, ConnectionState::Link(LinkReason::Attempting)).await;
    tokio::time::sleep(LONGER_THAN_A_RETRY).await;

    let daemon = start_device_daemon_at(device).await;
    let mut device_app = RecordingDeviceApp::connect(daemon.app_address).await;

    reaches(&mut state, ConnectionState::Connected).await;
    device_app.wait_for(&teardrop_shown()).await;
}

#[tokio::test]
async fn the_device_daemon_may_start_before_the_tray_core() {
    let daemon = start_device_daemon().await;
    let mut device_app = RecordingDeviceApp::connect(daemon.app_address).await;

    let mut state = run(
        Connection::new(daemon.tray_address, DeviceSettings::default()),
        &FakeLinkWatcher::new(Link::Present),
    );

    reaches(&mut state, ConnectionState::Connected).await;
    device_app.wait_for(&teardrop_shown()).await;
}

#[tokio::test]
async fn no_link_stops_retrying_until_the_link_appears_again() {
    let device = free_address().await;
    let link = FakeLinkWatcher::new(Link::Present);
    let mut state = run(Connection::new(device, DeviceSettings::default()), &link);
    reaches(&mut state, ConnectionState::Link(LinkReason::Attempting)).await;

    link.set(Link::Absent);
    reaches(&mut state, ConnectionState::NoLink).await;
    // The Device daemon is reachable now, but without the link nothing
    // tries to reach it.
    let listener = TcpListener::bind(device).await.unwrap();
    nobody_connects(&listener, LONGER_THAN_A_RETRY).await;

    // The link appears: an attempt follows at once, not after a retry delay.
    link.set(Link::Present);
    let attempt = tokio::time::timeout(RETRY_DELAY / 2, listener.accept()).await;
    assert!(attempt.is_ok(), "no attempt when the link appeared");
    reaches(&mut state, ConnectionState::Link(LinkReason::Attempting)).await;
}

#[tokio::test]
async fn the_tray_core_starts_in_no_link_without_trying() {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();

    let mut state = run(
        Connection::new(listener.local_addr().unwrap(), DeviceSettings::default()),
        &FakeLinkWatcher::new(Link::Absent),
    );

    reaches(&mut state, ConnectionState::NoLink).await;
    nobody_connects(&listener, LONGER_THAN_A_RETRY).await;
}

#[tokio::test]
async fn the_link_going_while_connected_ends_the_session_at_once() {
    let daemon = start_device_daemon().await;
    let link = FakeLinkWatcher::new(Link::Present);
    let mut state = run(
        Connection::new(daemon.tray_address, DeviceSettings::default()),
        &link,
    );
    reaches(&mut state, ConnectionState::Connected).await;

    link.set(Link::Absent);

    // Not after 3 s of silence: the session ends with the link.
    let gone = tokio::time::timeout(
        Duration::from_secs(1),
        state.wait_for(|state| *state == ConnectionState::NoLink),
    )
    .await
    .is_ok();
    assert!(gone, "still {:?}", *state.borrow());
}

#[tokio::test]
async fn a_failed_handshake_is_tried_again() {
    // A Device from another release: every Handshake fails with a protocol
    // mismatch.
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let _state = run(
        Connection::new(listener.local_addr().unwrap(), DeviceSettings::default()),
        &FakeLinkWatcher::new(Link::Present),
    );

    for attempt in 1..=2 {
        let (stream, _) = tokio::time::timeout(PATIENCE, listener.accept())
            .await
            .unwrap_or_else(|_| panic!("no attempt {attempt}"))
            .unwrap();
        let (read, write) = stream.into_split();
        let theirs = Handshake {
            protocol_version: ProtocolVersion(u16::MAX),
            // No update channel either: the Handshake fails (ADR-0009).
            update_channel: protocol::UpdateChannelVersion(0),
            software_version: SoftwareVersion::new(9, 0, 0),
        };
        let _mismatch = theirs
            .exchange(
                &mut MessageReader::<_, TrayMessage>::new(read),
                &mut MessageWriter::<_, DeviceMessage>::new(write),
            )
            .await;
    }
}

#[tokio::test(start_paused = true)]
async fn heartbeats_keep_a_quiet_session_connected() {
    let still = keep_clock_still();
    let daemon = start_device_daemon().await;
    let mut device_app = RecordingDeviceApp::connect(daemon.app_address).await;
    let mut state = run(
        Connection::new(daemon.tray_address, DeviceSettings::default()),
        &FakeLinkWatcher::new(Link::Present),
    );
    reaches(&mut state, ConnectionState::Connected).await;
    device_app.wait_for(&teardrop_shown()).await;
    state.mark_unchanged();

    // Ten quiet seconds: nothing plays anew, only heartbeats travel. The
    // clock moves a second at a time, and stands still while they do.
    for _ in 0..10 {
        advance_and_settle(Duration::from_secs(1)).await;
    }

    // Not even dropped and connected again in between.
    assert!(
        !state.has_changed().unwrap(),
        "the state changed to {:?}",
        *state.borrow()
    );
    drop(still);
}

#[tokio::test(start_paused = true)]
async fn a_session_that_ends_at_once_is_not_started_again_at_once() {
    let still = keep_clock_still();
    // A Device daemon that completes each Handshake and then closes, as one
    // whose newest-connection rule ends the session in favour of another
    // Tray app, or one that cannot read what follows the Handshake.
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let device = listener.local_addr().unwrap();
    let (accepted, accepts) = watch::channel(0_usize);
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            accepted.send_modify(|count| *count += 1);
            let (read, write) = stream.into_split();
            let _ended = Handshake::current(SoftwareVersion::new(0, 1, 0))
                .exchange(
                    &mut MessageReader::<_, TrayMessage>::new(read),
                    &mut MessageWriter::<_, DeviceMessage>::new(write),
                )
                .await;
        }
    });
    let _state = run(
        Connection::new(device, DeviceSettings::default()),
        &FakeLinkWatcher::new(Link::Present),
    );
    advance_and_settle(Duration::ZERO).await;
    assert_eq!(*accepts.borrow(), 1, "the first attempt");

    // The clock moves only a retry delay at a time: one attempt each.
    for round in 1..=3 {
        advance_and_settle(RETRY_DELAY).await;
        let count = *accepts.borrow();
        assert!(
            count <= round + 1,
            "{count} attempts in {round} retry delays"
        );
    }
    // And it does keep trying.
    assert!(*accepts.borrow() >= 2, "never tried again");
    drop(still);
}

#[tokio::test]
async fn a_setting_changed_while_disconnected_reaches_the_device_after_the_reconnect() {
    let daemon = start_device_daemon().await;
    let mut device_app = RecordingDeviceApp::connect(daemon.app_address).await;
    let connection = Connection::new(daemon.tray_address, DeviceSettings::default());
    let settings = connection.device_settings();
    let link = FakeLinkWatcher::new(Link::Present);
    let mut state = run(connection, &link);
    reaches(&mut state, ConnectionState::Connected).await;
    device_app
        .wait_for(&DaemonMessage::Settings(DeviceSettings::default()))
        .await;

    link.set(Link::Absent);
    reaches(&mut state, ConnectionState::NoLink).await;
    let changed = DeviceSettings {
        brightness: Brightness::new(40).unwrap(),
        ..DeviceSettings::default()
    };
    settings.send_replace(changed);
    link.set(Link::Present);

    reaches(&mut state, ConnectionState::Connected).await;
    device_app.wait_for(&DaemonMessage::Settings(changed)).await;
}
