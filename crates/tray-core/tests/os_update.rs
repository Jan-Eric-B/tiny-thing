//! Seam 1: OS updates from the Tray core's side against a stand-in Device
//! daemon that reports a scripted status and records the parts it receives
//! (`support/stand_in.rs`). The Tray core sends the TinyThing OS package it
//! offers only when nothing plays, only a newer version (the same one only
//! when named explicitly), never one that failed or that the Device runs, and
//! never while the Device is busy; it follows the update through the
//! Device's reboot to its outcome; and it sends an App update and an OS
//! update one after the other, the OS first.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

#[path = "support/stand_in.rs"]
mod stand_in;

use app_package::{AppInfo, Package};
use os_package::SigningKey;
use protocol::{
    AppUpdateState, DeviceSettings, FallbackReason, OsIdentity, OsUpdateState, PackageIdentity,
    RefusedReason, Sha256Hash, SoftwareVersion, UpdatePart, UpdateStatus,
};
use stand_in::{Received, Speaks, StandIn, stand_in};
use std::path::PathBuf;
use std::time::Duration;
use test_support::{TempFolder, advance_and_settle, keep_clock_still};
use tokio::sync::watch;
use tray_core::app_update::{AppUpdateProgress, BundledApp, UpdateFailure};
use tray_core::clock::FakeClock;
use tray_core::link::{FakeLinkWatcher, Link};
use tray_core::media::{FakeMediaSource, NowPlaying, PlaybackState};
use tray_core::os_update::{BundledOs, OsOrigin, OsUpdateFailure, OsUpdateProgress};
use tray_core::volume::FakeVolumeControl;
use tray_core::{Connection, OS_UPDATE_QUIET, RETRY_DELAY};

const OLD: SoftwareVersion = SoftwareVersion::new(0, 1, 0);
const NEW: SoftwareVersion = SoftwareVersion::new(0, 2, 0);

/// An OS package file of TinyThing OS `version` in its own folder.
struct OsPackageFile {
    _folder: TempFolder,
    path: PathBuf,
    payload: Vec<u8>,
    identity: PackageIdentity,
}

fn os_package_file(version: SoftwareVersion) -> OsPackageFile {
    let folder = TempFolder::new("os-update");
    let boot: Vec<u8> = (0..20_000).map(|i| (i % 249) as u8 + 1).collect();
    let root: Vec<u8> = (0..150_000).map(|i| (i % 241) as u8).collect();
    let package =
        os_package::build(version, &boot, &root, &SigningKey::from_bytes(&[7; 32])).unwrap();
    let path = folder.path().join("tinything-os.ttos");
    package
        .write_to(&mut std::fs::File::create(&path).unwrap())
        .unwrap();
    OsPackageFile {
        _folder: folder,
        path,
        payload: package.payload().to_vec(),
        identity: PackageIdentity {
            version,
            sha256: package.manifest().identity_sha256(),
        },
    }
}

impl OsPackageFile {
    fn offered(&self, origin: OsOrigin) -> BundledOs {
        BundledOs::read(&self.path, origin).unwrap()
    }
}

/// A Device that booted TinyThing OS `version`, written by a package whose
/// identity hash is all `hash` bytes.
fn booted(version: SoftwareVersion, hash: u8) -> UpdateStatus {
    UpdateStatus {
        os: Some(OsIdentity {
            version,
            sha256: Some(Sha256Hash([hash; 32])),
            image: protocol::ImageKind::Dev,
        }),
        ..UpdateStatus::default()
    }
}

/// A Device that booted the OS `identity`.
fn running_os(identity: PackageIdentity) -> UpdateStatus {
    UpdateStatus {
        os: Some(OsIdentity {
            version: identity.version,
            sha256: Some(identity.sha256),
            image: protocol::ImageKind::Dev,
        }),
        ..UpdateStatus::default()
    }
}

fn playing() -> Option<NowPlaying> {
    Some(NowPlaying {
        title: "Song".to_owned(),
        artist: "Artist".to_owned(),
        playback: PlaybackState::Playing,
        artwork: None,
        progress: None,
    })
}

/// Runs `connection` with a link that is always there and Now Playing from
/// `media`.
fn run(connection: Connection, media: FakeMediaSource) {
    let link = FakeLinkWatcher::new(Link::Present);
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
}

/// Starts a connection to a stand-in that speaks this protocol version and
/// reports `status`, offering `os`, with Now Playing from `media`. Returns
/// the stand-in, connected, and the OS update's progress.
async fn connected(
    status: UpdateStatus,
    os: BundledOs,
    media: FakeMediaSource,
) -> (StandIn, watch::Receiver<OsUpdateProgress>) {
    connected_speaking(Speaks::Same, status, os, media).await
}

async fn connected_speaking(
    speaks: Speaks,
    status: UpdateStatus,
    os: BundledOs,
    media: FakeMediaSource,
) -> (StandIn, watch::Receiver<OsUpdateProgress>) {
    let mut device = stand_in(speaks, status).await;
    let connection = Connection::new(device.address, DeviceSettings::default()).with_os(os);
    let progress = connection.os_update();
    run(connection, media);
    device.connected().await;
    (device, progress)
}

/// How far the paused clock moves at a time while a test waits for
/// something that takes time, or watches that nothing happens.
const STEP: Duration = Duration::from_millis(250);

/// How long of the paused clock a test waits for something to arrive.
const LONGEST_WAIT: Duration = Duration::from_secs(10);

/// How many times a test lets messages travel, with the clock still, before
/// it gives up on something that should happen at once.
const SETTLES: u32 = 100;

/// Lets messages travel with the clock still until `progress` is
/// `expected`.
async fn progress_is<T: PartialEq + std::fmt::Debug + Copy>(
    progress: &watch::Receiver<T>,
    expected: T,
) {
    for _ in 0..SETTLES {
        if *progress.borrow() == expected {
            return;
        }
        advance_and_settle(Duration::ZERO).await;
    }
    panic!("expected {expected:?}, still {:?}", *progress.borrow());
}

/// The next thing the stand-in receives, moving the clock on a [`STEP`] at
/// a time while nothing arrives.
async fn next_received(device: &mut StandIn) -> Received {
    let mut waited = Duration::ZERO;
    loop {
        if let Ok(received) = device.received.try_recv() {
            return received;
        }
        assert!(waited < LONGEST_WAIT, "nothing received");
        advance_and_settle(STEP).await;
        waited += STEP;
    }
}

/// Fails the test if the stand-in receives anything while the clock moves
/// on by `how_long`, a [`STEP`] at a time.
async fn nothing_arrives_for(device: &mut StandIn, how_long: Duration) {
    let mut waited = Duration::ZERO;
    while waited < how_long {
        advance_and_settle(STEP).await;
        waited += STEP;
        if let Ok(received) = device.received.try_recv() {
            panic!("received {received:?} after {waited:?}");
        }
    }
}

/// Fails the test if the stand-in receives anything over a time in which an
/// OS update that is due would have started.
async fn nothing_arrives(device: &mut StandIn) {
    nothing_arrives_for(device, OS_UPDATE_QUIET * 2).await;
}

/// Lets messages travel with the clock still, and fails the test if the
/// stand-in receives anything meanwhile.
async fn nothing_arrives_at_once(device: &mut StandIn) {
    for _ in 0..5 {
        advance_and_settle(Duration::ZERO).await;
    }
    if let Ok(received) = device.received.try_recv() {
        panic!("received {received:?}");
    }
}

/// Waits for the stand-in's next connection, moving the clock on past the
/// Tray core's retry delay.
async fn reconnects(device: &mut StandIn) {
    // The Tray core sees the connection end before its retry delay starts.
    advance_and_settle(Duration::ZERO).await;
    let received = next_received(device).await;
    assert!(matches!(received, Received::Connected), "{received:?}");
}

/// Takes one whole transfer and checks it is the OS package `package`.
async fn takes_the_os(device: &mut StandIn, package: &OsPackageFile) {
    let first = next_received(device).await;
    let (begin, payload) = device.transfer_from(first).await;
    assert!(matches!(begin, UpdatePart::BeginOs(_)), "{begin:?}");
    assert!(payload == package.payload, "the payload differs");
}

/// Takes one whole transfer and checks it is the Device app `package`.
async fn takes_the_device_app(device: &mut StandIn, package: &Package) {
    let first = next_received(device).await;
    let (begin, payload) = device.transfer_from(first).await;
    assert!(matches!(begin, UpdatePart::BeginApp(_)), "{begin:?}");
    assert!(payload == package.payload(), "the payload differs");
}

#[tokio::test(start_paused = true)]
async fn an_os_update_waits_while_something_plays_and_starts_when_playback_stops() {
    let _still = keep_clock_still();
    let package = os_package_file(NEW);
    let media = FakeMediaSource::new();
    media.set(playing());
    let (mut device, progress) = connected(
        booted(OLD, 1),
        package.offered(OsOrigin::Bundled),
        media.clone(),
    )
    .await;

    progress_is(&progress, OsUpdateProgress::Waiting { version: NEW }).await;
    nothing_arrives(&mut device).await;

    media.set(None);

    takes_the_os(&mut device, &package).await;
    progress_is(&progress, OsUpdateProgress::Installing { version: NEW }).await;
}

#[tokio::test(start_paused = true)]
async fn a_pause_that_is_over_at_once_starts_nothing() {
    // Between two songs some players report nothing playing for a moment.
    let _still = keep_clock_still();
    let package = os_package_file(NEW);
    let media = FakeMediaSource::new();
    media.set(playing());
    let (mut device, progress) = connected(
        booted(OLD, 1),
        package.offered(OsOrigin::Bundled),
        media.clone(),
    )
    .await;
    progress_is(&progress, OsUpdateProgress::Waiting { version: NEW }).await;

    media.set(None);
    nothing_arrives_for(&mut device, OS_UPDATE_QUIET / 2).await;
    media.set(playing());
    nothing_arrives_for(&mut device, OS_UPDATE_QUIET * 2).await;
    assert_eq!(
        *progress.borrow(),
        OsUpdateProgress::Waiting { version: NEW }
    );

    // A pause that lasts starts it.
    media.set(None);
    takes_the_os(&mut device, &package).await;
}

#[tokio::test(start_paused = true)]
async fn the_same_version_goes_out_only_when_named_explicitly() {
    let _still = keep_clock_still();
    let package = os_package_file(OLD);
    let (mut device, progress) = connected(
        booted(OLD, 1),
        package.offered(OsOrigin::Bundled),
        FakeMediaSource::new(),
    )
    .await;
    nothing_arrives(&mut device).await;
    assert_eq!(*progress.borrow(), OsUpdateProgress::Idle);

    let (mut device, _progress) = connected(
        booted(OLD, 1),
        package.offered(OsOrigin::Explicit),
        FakeMediaSource::new(),
    )
    .await;
    takes_the_os(&mut device, &package).await;
}

#[tokio::test(start_paused = true)]
async fn an_older_os_never_goes_out() {
    let _still = keep_clock_still();
    let package = os_package_file(OLD);
    let (mut device, _progress) = connected(
        booted(NEW, 1),
        package.offered(OsOrigin::Explicit),
        FakeMediaSource::new(),
    )
    .await;
    nothing_arrives(&mut device).await;
}

#[tokio::test(start_paused = true)]
async fn the_os_the_device_runs_is_not_sent_again() {
    let _still = keep_clock_still();
    let package = os_package_file(NEW);
    let (mut device, _progress) = connected(
        running_os(package.identity),
        package.offered(OsOrigin::Explicit),
        FakeMediaSource::new(),
    )
    .await;
    nothing_arrives(&mut device).await;
}

#[tokio::test(start_paused = true)]
async fn an_os_that_fell_back_is_not_sent_again_and_shows_why() {
    let _still = keep_clock_still();
    let package = os_package_file(NEW);
    let status = UpdateStatus {
        os_update: OsUpdateState::FellBack {
            os: package.identity,
            reason: FallbackReason::AppUnhealthy,
        },
        ..booted(OLD, 1)
    };
    let (mut device, progress) = connected(
        status,
        package.offered(OsOrigin::Explicit),
        FakeMediaSource::new(),
    )
    .await;

    progress_is(
        &progress,
        OsUpdateProgress::Failed {
            version: NEW,
            kept: Some(OLD),
            reason: OsUpdateFailure::FellBack(FallbackReason::AppUnhealthy),
        },
    )
    .await;
    nothing_arrives(&mut device).await;
}

#[tokio::test(start_paused = true)]
async fn an_os_refused_as_failed_before_is_not_sent_again() {
    let _still = keep_clock_still();
    let package = os_package_file(NEW);
    let status = UpdateStatus {
        os_update: OsUpdateState::Refused {
            reason: RefusedReason::FailedBefore,
            os: Some(package.identity),
        },
        ..booted(OLD, 1)
    };
    let (mut device, _progress) = connected(
        status,
        package.offered(OsOrigin::Bundled),
        FakeMediaSource::new(),
    )
    .await;
    nothing_arrives(&mut device).await;
}

#[tokio::test(start_paused = true)]
async fn nothing_goes_out_while_the_device_is_busy_and_it_goes_once_it_is_not() {
    let _still = keep_clock_still();
    let package = os_package_file(NEW);
    let busy = UpdateStatus {
        app_update: AppUpdateState::Trial {
            app: PackageIdentity {
                version: NEW,
                sha256: Sha256Hash([5; 32]),
            },
        },
        ..booted(OLD, 1)
    };
    let (mut device, _progress) = connected(
        busy,
        package.offered(OsOrigin::Bundled),
        FakeMediaSource::new(),
    )
    .await;
    nothing_arrives(&mut device).await;

    device.report(booted(OLD, 1));

    takes_the_os(&mut device, &package).await;
}

#[tokio::test(start_paused = true)]
async fn the_progress_follows_the_update_through_the_reboot_to_its_confirm() {
    let _still = keep_clock_still();
    let package = os_package_file(NEW);
    let (mut device, progress) = connected(
        booted(OLD, 1),
        package.offered(OsOrigin::Bundled),
        FakeMediaSource::new(),
    )
    .await;
    takes_the_os(&mut device, &package).await;
    progress_is(&progress, OsUpdateProgress::Installing { version: NEW }).await;

    // The answer to the Begin, then the install.
    device.report(UpdateStatus {
        os_update: OsUpdateState::Receiving,
        begins: 1,
        ..booted(OLD, 1)
    });
    progress_is(&progress, OsUpdateProgress::Installing { version: NEW }).await;
    let installed = UpdateStatus {
        os_update: OsUpdateState::Installed {
            os: package.identity,
        },
        begins: 1,
        ..booted(OLD, 1)
    };
    device.report(installed);
    progress_is(&progress, OsUpdateProgress::Restarting { version: NEW }).await;

    // The reboot: the link drops while the Device still shows the install,
    // and the progress stays once the Tray core has seen the drop.
    device.drop_connection();
    reconnects(&mut device).await;
    advance_and_settle(Duration::ZERO).await;
    assert_eq!(
        *progress.borrow(),
        OsUpdateProgress::Restarting { version: NEW },
        "the progress stays while the Device restarts"
    );

    // The Device comes back on the new OS, on trial.
    device.report(UpdateStatus {
        os_update: OsUpdateState::Trial {
            os: package.identity,
        },
        ..running_os(package.identity)
    });
    progress_is(&progress, OsUpdateProgress::Checking { version: NEW }).await;

    device.report(UpdateStatus {
        os_update: OsUpdateState::Confirmed {
            os: package.identity,
        },
        ..running_os(package.identity)
    });
    progress_is(&progress, OsUpdateProgress::Done { version: NEW }).await;
    nothing_arrives(&mut device).await;
}

#[tokio::test(start_paused = true)]
async fn a_fallback_after_the_reboot_shows_its_reason_and_the_os_kept() {
    let _still = keep_clock_still();
    let package = os_package_file(NEW);
    let (mut device, progress) = connected(
        booted(OLD, 1),
        package.offered(OsOrigin::Bundled),
        FakeMediaSource::new(),
    )
    .await;
    takes_the_os(&mut device, &package).await;
    device.report(UpdateStatus {
        os_update: OsUpdateState::Installed {
            os: package.identity,
        },
        begins: 1,
        ..booted(OLD, 1)
    });
    progress_is(&progress, OsUpdateProgress::Restarting { version: NEW }).await;

    device.report(UpdateStatus {
        os_update: OsUpdateState::FellBack {
            os: package.identity,
            reason: FallbackReason::NeverConfirmed,
        },
        ..booted(OLD, 1)
    });
    device.drop_connection();
    reconnects(&mut device).await;

    progress_is(
        &progress,
        OsUpdateProgress::Failed {
            version: NEW,
            kept: Some(OLD),
            reason: OsUpdateFailure::FellBack(FallbackReason::NeverConfirmed),
        },
    )
    .await;
    nothing_arrives(&mut device).await;
}

#[tokio::test(start_paused = true)]
async fn a_refusal_that_answers_the_begin_shows_why() {
    // That it ends the sending, and that an earlier refusal does not, is
    // tested in `update_run`: here the whole package goes out at once.
    let _still = keep_clock_still();
    let package = os_package_file(NEW);
    let (mut device, progress) = connected(
        booted(OLD, 1),
        package.offered(OsOrigin::Bundled),
        FakeMediaSource::new(),
    )
    .await;
    takes_the_os(&mut device, &package).await;

    device.report(UpdateStatus {
        os_update: OsUpdateState::Refused {
            reason: RefusedReason::UntrustedKey,
            os: None,
        },
        begins: 1,
        ..booted(OLD, 1)
    });

    progress_is(
        &progress,
        OsUpdateProgress::Failed {
            version: NEW,
            kept: Some(OLD),
            reason: OsUpdateFailure::Refused(RefusedReason::UntrustedKey),
        },
    )
    .await;
    nothing_arrives(&mut device).await;
}

#[tokio::test(start_paused = true)]
async fn a_device_busy_with_another_update_gets_the_os_again_once_it_is_not() {
    let _still = keep_clock_still();
    let package = os_package_file(NEW);
    let (mut device, progress) = connected(
        booted(OLD, 1),
        package.offered(OsOrigin::Bundled),
        FakeMediaSource::new(),
    )
    .await;
    takes_the_os(&mut device, &package).await;
    progress_is(&progress, OsUpdateProgress::Installing { version: NEW }).await;

    // The Device daemon refused the Begin: it was busy (still starting, say).
    device.report(UpdateStatus {
        os_update: OsUpdateState::Refused {
            reason: RefusedReason::Busy,
            os: Some(package.identity),
        },
        begins: 1,
        ..booted(OLD, 1)
    });
    nothing_arrives_at_once(&mut device).await;
    assert_eq!(
        *progress.borrow(),
        OsUpdateProgress::Installing { version: NEW },
        "a busy Device is no failure"
    );

    device.report(UpdateStatus {
        begins: 1,
        ..booted(OLD, 1)
    });
    // It tries again after the retry delay.
    nothing_arrives_for(&mut device, RETRY_DELAY - STEP).await;
    takes_the_os(&mut device, &package).await;
    progress_is(&progress, OsUpdateProgress::Installing { version: NEW }).await;
}

#[tokio::test(start_paused = true)]
async fn the_os_goes_over_the_update_channel_too() {
    let _still = keep_clock_still();
    let package = os_package_file(NEW);
    let (mut device, progress) = connected_speaking(
        Speaks::Other,
        booted(OLD, 1),
        package.offered(OsOrigin::Bundled),
        FakeMediaSource::new(),
    )
    .await;
    takes_the_os(&mut device, &package).await;
    progress_is(&progress, OsUpdateProgress::Installing { version: NEW }).await;

    device.report(UpdateStatus {
        os_update: OsUpdateState::Installed {
            os: package.identity,
        },
        begins: 1,
        ..booted(OLD, 1)
    });
    progress_is(&progress, OsUpdateProgress::Restarting { version: NEW }).await;
}

/// A package of the Device app [`NEW`].
fn app_package() -> Package {
    let payload = (0..100 * 1024).map(|i| (i % 253) as u8).collect();
    let info = AppInfo {
        version: NEW,
        target: "aarch64-unknown-linux-musl".to_owned(),
        local_protocol: protocol::local::LOCAL_PROTOCOL_VERSION,
    };
    app_package::build(payload, info, &SigningKey::from_bytes(&[7; 32]))
}

fn app_of(package: &Package) -> PackageIdentity {
    PackageIdentity {
        version: package.manifest().version,
        sha256: package.manifest().payload_sha256,
    }
}

/// A Device that booted TinyThing OS [`OLD`] and runs an old Device app.
fn old_device() -> UpdateStatus {
    UpdateStatus {
        installed_app: Some(PackageIdentity {
            version: OLD,
            sha256: Sha256Hash([1; 32]),
        }),
        ..booted(OLD, 1)
    }
}

/// Starts a connection offering both `os` and `app`. Returns the stand-in,
/// connected, and the OS update's progress.
async fn connected_with_both(
    status: UpdateStatus,
    os: BundledOs,
    app: BundledApp,
    media: FakeMediaSource,
) -> (StandIn, watch::Receiver<OsUpdateProgress>) {
    let mut device = stand_in(Speaks::Same, status).await;
    let connection = Connection::new(device.address, DeviceSettings::default())
        .with_device_app(app)
        .with_os(os);
    let progress = connection.os_update();
    run(connection, media);
    device.connected().await;
    (device, progress)
}

#[tokio::test(start_paused = true)]
async fn the_os_goes_first_and_the_device_app_not_alongside_it() {
    let _still = keep_clock_still();
    let os = os_package_file(NEW);
    let app = app_package();
    let (mut device, _progress) = connected_with_both(
        old_device(),
        os.offered(OsOrigin::Bundled),
        BundledApp::new(app.clone()).unwrap(),
        FakeMediaSource::new(),
    )
    .await;
    device.answer_begins();

    takes_the_os(&mut device, &os).await;
    // The Device installs it and restarts: no App update in between.
    nothing_arrives(&mut device).await;
    device.report(UpdateStatus {
        os_update: OsUpdateState::Installed { os: os.identity },
        begins: 1,
        ..old_device()
    });
    nothing_arrives(&mut device).await;
}

#[tokio::test(start_paused = true)]
async fn the_os_waits_until_the_device_answered_the_begin_of_the_device_app() {
    let _still = keep_clock_still();
    let os = os_package_file(NEW);
    let app = app_package();
    let media = FakeMediaSource::new();
    media.set(playing());
    let (mut device, progress) = connected_with_both(
        old_device(),
        os.offered(OsOrigin::Bundled),
        BundledApp::new(app.clone()).unwrap(),
        media.clone(),
    )
    .await;
    takes_the_device_app(&mut device, &app).await;

    // The Device app's End is out, but no status has answered its Begin
    // yet: the Device may still take it in and install it.
    media.set(None);
    nothing_arrives(&mut device).await;
    assert_eq!(
        *progress.borrow(),
        OsUpdateProgress::Waiting { version: NEW },
        "the OS is due and waits for the Device app"
    );

    device.report(UpdateStatus {
        app_update: AppUpdateState::Trial { app: app_of(&app) },
        begins: 1,
        ..old_device()
    });
    nothing_arrives(&mut device).await;

    device.report(UpdateStatus {
        installed_app: Some(app_of(&app)),
        begins: 1,
        ..old_device()
    });
    takes_the_os(&mut device, &os).await;
}

#[tokio::test(start_paused = true)]
async fn the_device_app_goes_while_the_os_waits_for_playback_to_stop() {
    let _still = keep_clock_still();
    let os = os_package_file(NEW);
    let app = app_package();
    let media = FakeMediaSource::new();
    media.set(playing());
    let (mut device, _progress) = connected_with_both(
        old_device(),
        os.offered(OsOrigin::Bundled),
        BundledApp::new(app.clone()).unwrap(),
        media.clone(),
    )
    .await;

    takes_the_device_app(&mut device, &app).await;
    // Playback stops while the Device app is on trial: the OS waits for it.
    device.report(UpdateStatus {
        app_update: AppUpdateState::Trial { app: app_of(&app) },
        begins: 1,
        ..old_device()
    });
    media.set(None);
    nothing_arrives(&mut device).await;

    device.report(UpdateStatus {
        installed_app: Some(app_of(&app)),
        begins: 1,
        ..old_device()
    });
    takes_the_os(&mut device, &os).await;
}

#[tokio::test(start_paused = true)]
async fn a_device_app_refused_for_its_local_protocol_goes_again_only_after_the_os_changed() {
    let _still = keep_clock_still();
    let app = app_package();
    let mut device = stand_in(Speaks::Same, old_device()).await;
    let connection = Connection::new(device.address, DeviceSettings::default())
        .with_device_app(BundledApp::new(app.clone()).unwrap());
    let progress = connection.app_update();
    run(connection, FakeMediaSource::new());
    device.connected().await;
    takes_the_device_app(&mut device, &app).await;

    device.report(UpdateStatus {
        app_update: AppUpdateState::Refused {
            reason: RefusedReason::LocalProtocol,
            app: Some(app_of(&app)),
        },
        begins: 1,
        ..old_device()
    });
    progress_is(
        &progress,
        AppUpdateProgress::Failed {
            version: NEW,
            kept: Some(OLD),
            reason: UpdateFailure::Refused(RefusedReason::LocalProtocol),
        },
    )
    .await;

    // The same Device daemon after a reconnect still shows the refusal:
    // nothing.
    device.drop_connection();
    reconnects(&mut device).await;
    nothing_arrives(&mut device).await;

    // The Device rebooted into another OS (an OS update from elsewhere): its
    // Device daemon starts afresh and shows no refusal. The Device app goes
    // again.
    device.report(UpdateStatus {
        os: booted(NEW, 2).os,
        ..old_device()
    });
    device.drop_connection();
    reconnects(&mut device).await;
    takes_the_device_app(&mut device, &app).await;
}
