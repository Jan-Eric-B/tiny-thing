//! Seam 1: the Tray core learns what the Device is made of: the Device
//! daemon's version from the Handshake, the Device app's version when the app
//! reports it to the Device daemon (also when it starts later than the Tray
//! app connects), and the TinyThing OS version and active Slot once the OS
//! reports them (unknown until tickets 11 to 14). The Connection shows it
//! while Connected and nothing once the session has ended.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

mod support;

use protocol::{DeviceSettings, DeviceStatus, SoftwareVersion};
use std::time::Duration;
use support::{RecordingDeviceApp, spawn_session};
use test_support::{PATIENCE, start_device_daemon};
use tokio::sync::watch;
use tray_core::clock::FakeClock;
use tray_core::link::{FakeLinkWatcher, Link};
use tray_core::media::FakeMediaSource;
use tray_core::volume::FakeVolumeControl;
use tray_core::{Connection, ConnectionState, DeviceInfo, Session};

const APP_VERSION: SoftwareVersion = SoftwareVersion::new(0, 3, 1);

/// The Device app's version in what the session or connection knows.
fn app_version(info: &Option<DeviceInfo>) -> Option<SoftwareVersion> {
    info.as_ref().and_then(|info| info.status.app_version)
}

/// Waits until `info` satisfies `matches`, failing the test after `PATIENCE`.
async fn info_where<T: Clone + std::fmt::Debug>(
    info: &mut watch::Receiver<T>,
    what: &str,
    matches: impl Fn(&T) -> bool,
) -> T {
    let found = tokio::time::timeout(PATIENCE, info.wait_for(matches))
        .await
        .map(|found| found.unwrap().clone());
    match found {
        Ok(found) => found,
        Err(_) => panic!("expected {what}, got {:?}", *info.borrow()),
    }
}

#[tokio::test]
async fn after_the_handshake_the_tray_core_knows_the_device_daemons_version() {
    let daemon = start_device_daemon().await;

    let session = Session::connect(daemon.tray_address).await.unwrap();

    assert_eq!(
        *session.device_info().borrow(),
        Some(DeviceInfo {
            daemon_version: device_daemon::DEVICE_DAEMON_VERSION,
            status: DeviceStatus::default(),
        })
    );
}

#[tokio::test]
async fn the_device_app_version_reaches_the_tray_core() {
    let daemon = start_device_daemon().await;
    let mut device_app = RecordingDeviceApp::connect(daemon.app_address).await;
    device_app.report_version(APP_VERSION).await;
    let session = Session::connect(daemon.tray_address).await.unwrap();
    let mut info = session.device_info();
    spawn_session(session, FakeMediaSource::new());

    let known = info_where(&mut info, "the Device app version", |info| {
        app_version(info) == Some(APP_VERSION)
    })
    .await;

    assert_eq!(
        known.unwrap().daemon_version,
        device_daemon::DEVICE_DAEMON_VERSION
    );
}

#[tokio::test]
async fn a_late_device_app_version_reaches_the_tray_core() {
    let daemon = start_device_daemon().await;
    let session = Session::connect(daemon.tray_address).await.unwrap();
    let mut info = session.device_info();
    spawn_session(session, FakeMediaSource::new());
    // The session is up and the Device app has not said anything yet.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(app_version(&info.borrow()), None);

    let mut device_app = RecordingDeviceApp::connect(daemon.app_address).await;
    device_app.report_version(APP_VERSION).await;

    info_where(&mut info, "the Device app version", |info| {
        app_version(info) == Some(APP_VERSION)
    })
    .await;
}

#[tokio::test]
async fn a_new_device_app_version_replaces_the_old_one() {
    let daemon = start_device_daemon().await;
    let mut device_app = RecordingDeviceApp::connect(daemon.app_address).await;
    device_app.report_version(APP_VERSION).await;
    let session = Session::connect(daemon.tray_address).await.unwrap();
    let mut info = session.device_info();
    spawn_session(session, FakeMediaSource::new());
    info_where(&mut info, "the first Device app version", |info| {
        app_version(info) == Some(APP_VERSION)
    })
    .await;

    // After an App update the new Device app reports its own version.
    let mut updated_app = RecordingDeviceApp::connect(daemon.app_address).await;
    updated_app
        .report_version(SoftwareVersion::new(0, 4, 0))
        .await;

    info_where(&mut info, "the new Device app version", |info| {
        app_version(info) == Some(SoftwareVersion::new(0, 4, 0))
    })
    .await;
}

#[tokio::test]
async fn a_device_daemon_that_keeps_the_app_version_tells_the_next_tray_app_at_once() {
    let daemon = start_device_daemon().await;
    let mut device_app = RecordingDeviceApp::connect(daemon.app_address).await;
    device_app.report_version(APP_VERSION).await;
    let first = Session::connect(daemon.tray_address).await.unwrap();
    let mut first_info = first.device_info();
    let running = spawn_session(first, FakeMediaSource::new());
    info_where(&mut first_info, "the Device app version", |info| {
        app_version(info) == Some(APP_VERSION)
    })
    .await;
    running.abort();

    let second = Session::connect(daemon.tray_address).await.unwrap();
    let mut second_info = second.device_info();
    spawn_session(second, FakeMediaSource::new());

    info_where(&mut second_info, "the Device app version", |info| {
        app_version(info) == Some(APP_VERSION)
    })
    .await;
}

#[tokio::test]
async fn the_connection_shows_the_device_while_connected_and_nothing_after() {
    let daemon = start_device_daemon().await;
    let mut device_app = RecordingDeviceApp::connect(daemon.app_address).await;
    device_app.report_version(APP_VERSION).await;
    let connection = Connection::new(daemon.tray_address, DeviceSettings::default());
    let mut status = connection.device_info();
    let mut state = connection.state();
    assert_eq!(*status.borrow(), None, "a Device before any connection");
    let link = FakeLinkWatcher::new(Link::Present);
    let running = tokio::spawn(async move {
        connection
            .run(
                &link,
                &FakeMediaSource::new(),
                &FakeVolumeControl::default(),
                &FakeClock::default(),
            )
            .await
    });

    let known = info_where(&mut status, "the Device while Connected", |info| {
        info.as_ref()
            .is_some_and(|info| info.status.app_version == Some(APP_VERSION))
    })
    .await;
    assert_eq!(
        known.map(|info| info.daemon_version),
        Some(device_daemon::DEVICE_DAEMON_VERSION)
    );
    assert_eq!(*state.borrow_and_update(), ConnectionState::Connected);

    // The Device goes away: the session ends and the Device is no longer
    // known.
    drop(daemon);
    info_where(
        &mut status,
        "no Device after the session ended",
        Option::is_none,
    )
    .await;
    running.abort();
}
