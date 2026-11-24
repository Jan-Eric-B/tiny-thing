//! Seam 1: how a running session ends. The Tray app reconnects after the
//! first ending and stops after the second, so the two must stay apart.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

mod support;

use protocol::local::DaemonMessage;
use support::RecordingDeviceApp;
use test_support::{PATIENCE, start_device_daemon};
use tray_core::media::{FakeMediaSource, NowPlaying, PlaybackState};
use tray_core::volume::FakeVolumeControl;
use tray_core::{Session, SessionError};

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
    DaemonMessage::NowPlaying(Some(teardrop().to_device(tokio::time::Instant::now())))
}

#[tokio::test]
async fn the_session_reports_the_device_gone_when_the_device_daemon_stops() {
    let daemon = start_device_daemon().await;
    let mut device_app = RecordingDeviceApp::connect(daemon.app_address).await;
    let media = FakeMediaSource::new();
    media.set(Some(teardrop()));
    let session = Session::connect(daemon.tray_address).await.unwrap();
    let running =
        tokio::spawn(async move { session.run(&media, &FakeVolumeControl::default()).await });
    device_app.wait_for(&teardrop_shown()).await;

    drop(daemon);

    let result = tokio::time::timeout(PATIENCE, running)
        .await
        .expect("the session outlived the Device daemon")
        .unwrap();
    assert!(
        matches!(result, Err(SessionError::DeviceGone)),
        "{result:?}"
    );
}

#[tokio::test]
async fn the_session_ends_cleanly_when_the_media_source_stops() {
    let daemon = start_device_daemon().await;
    let mut device_app = RecordingDeviceApp::connect(daemon.app_address).await;
    let media = FakeMediaSource::new();
    media.set(Some(teardrop()));
    let session = Session::connect(daemon.tray_address).await.unwrap();
    let media_for_session = media.clone();
    let running = tokio::spawn(async move {
        session
            .run(&media_for_session, &FakeVolumeControl::default())
            .await
    });
    device_app.wait_for(&teardrop_shown()).await;

    media.stop();

    let result = tokio::time::timeout(PATIENCE, running)
        .await
        .expect("the session outlived its media source")
        .unwrap();
    assert!(matches!(result, Ok(())), "{result:?}");
}
