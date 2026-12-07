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
use test_support::{PATIENCE, TempFolder};
use tokio::sync::watch;
use tray_core::app_update::{AppUpdateProgress, BundledApp, UpdateFailure};
use tray_core::clock::FakeClock;
use tray_core::link::{FakeLinkWatcher, Link};
use tray_core::media::{FakeMediaSource, NowPlaying, PlaybackState};
use tray_core::os_update::{BundledOs, OsOrigin, OsUpdateFailure, OsUpdateProgress};
use tray_core::volume::FakeVolumeControl;
use tray_core::{Connection, OS_UPDATE_QUIET};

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
    let mut device = stand_in(Speaks::Same, status).await;
    let connection = Connection::new(device.address, DeviceSettings::default()).with_os(os);
    let progress = connection.os_update();
    run(connection, media);
    device.connected().await;
    (device, progress)
}

/// Waits until `progress` is `expected`, failing the test after
/// [`PATIENCE`] and the quiet time.
async fn progress_is<T: PartialEq + std::fmt::Debug + Copy>(
    progress: &mut watch::Receiver<T>,
    expected: T,
) {
    let found = tokio::time::timeout(
        PATIENCE + OS_UPDATE_QUIET,
        progress.wait_for(|now| *now == expected),
    )
    .await
    .is_ok();
    assert!(
        found,
        "expected {expected:?}, still {:?}",
        *progress.borrow()
    );
}

/// Takes one whole transfer and checks it is the OS package `package`.
async fn takes_the_os(device: &mut StandIn, package: &OsPackageFile) {
    let (begin, payload) = tokio::time::timeout(PATIENCE + OS_UPDATE_QUIET, device.one_transfer())
        .await
        .expect("no OS update arrived");
    assert!(matches!(begin, UpdatePart::BeginOs(_)), "{begin:?}");
    assert!(payload == package.payload, "the payload differs");
}

#[tokio::test]
async fn an_os_update_waits_while_something_plays_and_starts_when_playback_stops() {
    let package = os_package_file(NEW);
    let media = FakeMediaSource::new();
    media.set(playing());
    let (mut device, mut progress) = connected(
        booted(OLD, 1),
        package.offered(OsOrigin::Bundled),
        media.clone(),
    )
    .await;

    progress_is(&mut progress, OsUpdateProgress::Waiting { version: NEW }).await;
    tokio::time::sleep(OS_UPDATE_QUIET).await;
    device.nothing_more().await;

    media.set(None);

    takes_the_os(&mut device, &package).await;
    progress_is(&mut progress, OsUpdateProgress::Installing { version: NEW }).await;
}

#[tokio::test]
async fn a_pause_that_is_over_at_once_starts_nothing() {
    // Between two songs some players report nothing playing for a moment.
    let package = os_package_file(NEW);
    let media = FakeMediaSource::new();
    media.set(playing());
    let (mut device, mut progress) = connected(
        booted(OLD, 1),
        package.offered(OsOrigin::Bundled),
        media.clone(),
    )
    .await;
    progress_is(&mut progress, OsUpdateProgress::Waiting { version: NEW }).await;

    media.set(None);
    media.set(playing());

    tokio::time::sleep(OS_UPDATE_QUIET).await;
    device.nothing_more().await;
}

#[tokio::test]
async fn the_same_version_goes_out_only_when_named_explicitly() {
    let package = os_package_file(OLD);
    let (mut device, progress) = connected(
        booted(OLD, 1),
        package.offered(OsOrigin::Bundled),
        FakeMediaSource::new(),
    )
    .await;
    tokio::time::sleep(OS_UPDATE_QUIET).await;
    device.nothing_more().await;
    assert_eq!(*progress.borrow(), OsUpdateProgress::Idle);

    let (mut device, _progress) = connected(
        booted(OLD, 1),
        package.offered(OsOrigin::Explicit),
        FakeMediaSource::new(),
    )
    .await;
    takes_the_os(&mut device, &package).await;
}

#[tokio::test]
async fn an_older_os_never_goes_out() {
    let package = os_package_file(OLD);
    let (mut device, _progress) = connected(
        booted(NEW, 1),
        package.offered(OsOrigin::Explicit),
        FakeMediaSource::new(),
    )
    .await;
    tokio::time::sleep(OS_UPDATE_QUIET).await;
    device.nothing_more().await;
}

#[tokio::test]
async fn the_os_the_device_runs_is_not_sent_again() {
    let package = os_package_file(NEW);
    let (mut device, _progress) = connected(
        running_os(package.identity),
        package.offered(OsOrigin::Explicit),
        FakeMediaSource::new(),
    )
    .await;
    tokio::time::sleep(OS_UPDATE_QUIET).await;
    device.nothing_more().await;
}

#[tokio::test]
async fn an_os_that_fell_back_is_not_sent_again_and_shows_why() {
    let package = os_package_file(NEW);
    let status = UpdateStatus {
        os_update: OsUpdateState::FellBack {
            os: package.identity,
            reason: FallbackReason::AppUnhealthy,
        },
        ..booted(OLD, 1)
    };
    let (mut device, mut progress) = connected(
        status,
        package.offered(OsOrigin::Explicit),
        FakeMediaSource::new(),
    )
    .await;

    progress_is(
        &mut progress,
        OsUpdateProgress::Failed {
            version: NEW,
            kept: Some(OLD),
            reason: OsUpdateFailure::FellBack(FallbackReason::AppUnhealthy),
        },
    )
    .await;
    tokio::time::sleep(OS_UPDATE_QUIET).await;
    device.nothing_more().await;
}

#[tokio::test]
async fn an_os_refused_as_failed_before_is_not_sent_again() {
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
    tokio::time::sleep(OS_UPDATE_QUIET).await;
    device.nothing_more().await;
}

#[tokio::test]
async fn nothing_goes_out_while_the_device_is_busy_and_it_goes_once_it_is_not() {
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
    tokio::time::sleep(OS_UPDATE_QUIET).await;
    device.nothing_more().await;

    device.report(booted(OLD, 1));

    takes_the_os(&mut device, &package).await;
}

#[tokio::test]
async fn the_progress_follows_the_update_through_the_reboot_to_its_confirm() {
    let package = os_package_file(NEW);
    let (mut device, mut progress) = connected(
        booted(OLD, 1),
        package.offered(OsOrigin::Bundled),
        FakeMediaSource::new(),
    )
    .await;
    takes_the_os(&mut device, &package).await;
    progress_is(&mut progress, OsUpdateProgress::Installing { version: NEW }).await;

    // The answer to the Begin, then the install.
    device.report(UpdateStatus {
        os_update: OsUpdateState::Receiving,
        begins: 1,
        ..booted(OLD, 1)
    });
    progress_is(&mut progress, OsUpdateProgress::Installing { version: NEW }).await;
    device.report(UpdateStatus {
        os_update: OsUpdateState::Installed {
            os: package.identity,
        },
        begins: 1,
        ..booted(OLD, 1)
    });
    progress_is(&mut progress, OsUpdateProgress::Restarting { version: NEW }).await;

    // The reboot: the link drops, and the Device comes back on the new OS,
    // on trial.
    device.report(UpdateStatus {
        os_update: OsUpdateState::Trial {
            os: package.identity,
        },
        ..running_os(package.identity)
    });
    device.drop_connection();
    assert_eq!(
        *progress.borrow(),
        OsUpdateProgress::Restarting { version: NEW },
        "the progress stays while the Device restarts"
    );
    device.connected().await;
    progress_is(&mut progress, OsUpdateProgress::Checking { version: NEW }).await;

    device.report(UpdateStatus {
        os_update: OsUpdateState::Confirmed {
            os: package.identity,
        },
        ..running_os(package.identity)
    });
    progress_is(&mut progress, OsUpdateProgress::Done { version: NEW }).await;
    device.nothing_more().await;
}

#[tokio::test]
async fn a_fallback_after_the_reboot_shows_its_reason_and_the_os_kept() {
    let package = os_package_file(NEW);
    let (mut device, mut progress) = connected(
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
    progress_is(&mut progress, OsUpdateProgress::Restarting { version: NEW }).await;

    device.report(UpdateStatus {
        os_update: OsUpdateState::FellBack {
            os: package.identity,
            reason: FallbackReason::NeverConfirmed,
        },
        ..booted(OLD, 1)
    });
    device.drop_connection();
    device.connected().await;

    progress_is(
        &mut progress,
        OsUpdateProgress::Failed {
            version: NEW,
            kept: Some(OLD),
            reason: OsUpdateFailure::FellBack(FallbackReason::NeverConfirmed),
        },
    )
    .await;
    device.nothing_more().await;
}

#[tokio::test]
async fn a_refusal_that_answers_the_begin_ends_the_sending_and_shows_why() {
    let package = os_package_file(NEW);
    let (mut device, mut progress) = connected(
        booted(OLD, 1),
        package.offered(OsOrigin::Bundled),
        FakeMediaSource::new(),
    )
    .await;
    let begin = tokio::time::timeout(PATIENCE + OS_UPDATE_QUIET, device.next())
        .await
        .unwrap();
    assert!(
        matches!(begin, Received::Part(UpdatePart::BeginOs(_))),
        "{begin:?}"
    );

    device.report(UpdateStatus {
        os_update: OsUpdateState::Refused {
            reason: RefusedReason::UntrustedKey,
            os: None,
        },
        begins: 1,
        ..booted(OLD, 1)
    });

    progress_is(
        &mut progress,
        OsUpdateProgress::Failed {
            version: NEW,
            kept: Some(OLD),
            reason: OsUpdateFailure::Refused(RefusedReason::UntrustedKey),
        },
    )
    .await;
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

/// Starts a connection offering both `os` and `app`.
async fn connected_with_both(
    status: UpdateStatus,
    os: BundledOs,
    app: BundledApp,
    media: FakeMediaSource,
) -> StandIn {
    let mut device = stand_in(Speaks::Same, status).await;
    let connection = Connection::new(device.address, DeviceSettings::default())
        .with_device_app(app)
        .with_os(os);
    run(connection, media);
    device.connected().await;
    device
}

#[tokio::test]
async fn the_os_goes_first_and_the_device_app_not_alongside_it() {
    let os = os_package_file(NEW);
    let app = app_package();
    let mut device = connected_with_both(
        old_device(),
        os.offered(OsOrigin::Bundled),
        BundledApp::new(app.clone()).unwrap(),
        FakeMediaSource::new(),
    )
    .await;

    takes_the_os(&mut device, &os).await;
    // The Device installs it and restarts: no App update in between.
    device.report(UpdateStatus {
        os_update: OsUpdateState::Installed { os: os.identity },
        begins: 1,
        ..old_device()
    });
    device.nothing_more().await;
}

#[tokio::test]
async fn the_device_app_goes_while_the_os_waits_for_playback_to_stop() {
    let os = os_package_file(NEW);
    let app = app_package();
    let media = FakeMediaSource::new();
    media.set(playing());
    let mut device = connected_with_both(
        old_device(),
        os.offered(OsOrigin::Bundled),
        BundledApp::new(app.clone()).unwrap(),
        media.clone(),
    )
    .await;

    assert_eq!(device.one_update().await, app.payload());
    // Playback stops while the Device app is on trial: the OS waits for it.
    device.report(UpdateStatus {
        app_update: AppUpdateState::Trial { app: app_of(&app) },
        begins: 1,
        ..old_device()
    });
    media.set(None);
    tokio::time::sleep(OS_UPDATE_QUIET).await;
    device.nothing_more().await;

    device.report(UpdateStatus {
        installed_app: Some(app_of(&app)),
        begins: 1,
        ..old_device()
    });
    takes_the_os(&mut device, &os).await;
}

#[tokio::test]
async fn a_device_app_refused_for_its_local_protocol_goes_again_only_after_the_os_changed() {
    let app = app_package();
    let mut device = stand_in(Speaks::Same, old_device()).await;
    let connection = Connection::new(device.address, DeviceSettings::default())
        .with_device_app(BundledApp::new(app.clone()).unwrap());
    let mut progress = connection.app_update();
    run(connection, FakeMediaSource::new());
    device.connected().await;
    assert_eq!(device.one_update().await, app.payload());

    let refused = UpdateStatus {
        app_update: AppUpdateState::Refused {
            reason: RefusedReason::LocalProtocol,
            app: Some(app_of(&app)),
        },
        begins: 1,
        ..old_device()
    };
    device.report(refused.clone());
    progress_is(
        &mut progress,
        AppUpdateProgress::Failed {
            version: NEW,
            kept: Some(OLD),
            reason: UpdateFailure::Refused(RefusedReason::LocalProtocol),
        },
    )
    .await;

    // The same OS after a reconnect: nothing.
    device.drop_connection();
    device.connected().await;
    device.nothing_more().await;

    // Another OS (an OS update from elsewhere): the Device app goes again.
    device.report(UpdateStatus {
        os: booted(NEW, 2).os,
        ..refused
    });
    device.drop_connection();
    device.connected().await;
    assert_eq!(device.one_update().await, app.payload());
}
