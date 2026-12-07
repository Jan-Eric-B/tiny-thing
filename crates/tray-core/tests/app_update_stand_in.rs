//! App updates from the Tray core's side against a stand-in Device daemon that
//! reports a scripted status and records the parts it receives: what the real
//! Device daemon does not easily show (a refusal while sending, a refusal
//! after a reconnect, the progress while sending, a Device daemon that cannot
//! tell its Device app). The tests against the real Device daemon are in
//! `app_update.rs`.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

#[path = "support/stand_in.rs"]
mod stand_in;

use app_package::{AppInfo, Package, SigningKey};
use protocol::{
    AppUpdateState, DeviceSettings, PROTOCOL_VERSION, PackageIdentity, ProtocolVersion,
    RefusedReason, RollbackReason, Sha256Hash, SoftwareVersion, UpdatePart, UpdateStatus,
};
use stand_in::{QUIET, Received, Speaks, stand_in};
use test_support::PATIENCE;
use tokio::sync::watch;
use tray_core::app_update::{AppUpdateProgress, BundledApp, UpdateFailure};
use tray_core::clock::FakeClock;
use tray_core::link::{FakeLinkWatcher, Link};
use tray_core::media::FakeMediaSource;
use tray_core::volume::FakeVolumeControl;
use tray_core::{Connection, ConnectionState, LinkReason};

const OLD: SoftwareVersion = SoftwareVersion::new(0, 1, 0);
const NEW: SoftwareVersion = SoftwareVersion::new(0, 2, 0);

/// A package of the Device app [`NEW`] with a payload of `len` bytes.
fn package(len: usize) -> Package {
    let payload = (0..len).map(|i| (i % 253) as u8).collect();
    let info = AppInfo {
        version: NEW,
        target: "aarch64-unknown-linux-musl".to_owned(),
        local_protocol: protocol::local::LOCAL_PROTOCOL_VERSION,
    };
    app_package::build(payload, info, &SigningKey::from_bytes(&[7; 32]))
}

fn running(identity: PackageIdentity) -> UpdateStatus {
    UpdateStatus {
        installed_app: Some(identity),
        ..UpdateStatus::default()
    }
}

fn old_app() -> PackageIdentity {
    PackageIdentity {
        version: OLD,
        sha256: Sha256Hash([1; 32]),
    }
}

fn app_of(package: &Package) -> PackageIdentity {
    PackageIdentity {
        version: package.manifest().version,
        sha256: package.manifest().payload_sha256,
    }
}

/// Runs `connection` with a link that is always there.
fn run(connection: Connection) {
    let link = FakeLinkWatcher::new(Link::Present);
    tokio::spawn(async move {
        connection
            .run(
                &link,
                &FakeMediaSource::new(),
                &FakeVolumeControl::default(),
                &FakeClock::default(),
            )
            .await;
    });
}

/// Waits until `progress` is one that `wanted`, failing the test after
/// [`PATIENCE`].
async fn progress_where(
    progress: &mut watch::Receiver<AppUpdateProgress>,
    what: &str,
    wanted: impl FnMut(&AppUpdateProgress) -> bool,
) -> AppUpdateProgress {
    let found = tokio::time::timeout(PATIENCE, progress.wait_for(wanted))
        .await
        .map(|found| *found.unwrap());
    found.unwrap_or_else(|_| panic!("expected {what}, still {:?}", *progress.borrow()))
}

#[tokio::test]
async fn a_device_app_that_differs_gets_the_bundled_one_once() {
    let package = package(150 * 1024);
    let mut device = stand_in(Speaks::Same, running(old_app())).await;
    let connection = Connection::new(device.address, DeviceSettings::default())
        .with_device_app(BundledApp::new(package.clone()).unwrap());
    run(connection);

    device.connected().await;
    assert_eq!(device.one_update().await, package.payload());
    // A status that would call for it again changes nothing within the
    // session.
    device.report(UpdateStatus {
        app_update: AppUpdateState::Refused {
            reason: RefusedReason::Storage,
            app: Some(app_of(&package)),
        },
        ..running(old_app())
    });
    device.nothing_more().await;
}

#[test]
fn a_bundled_package_is_read_from_its_file() {
    let folder = test_support::TempFolder::new("bundled-device-app");
    let path = folder.path().join("device-app.ttapp");
    let package = package(1024);
    package
        .write_to(&mut std::fs::File::create(&path).unwrap())
        .unwrap();

    let bundled = BundledApp::read(&path).unwrap();

    assert_eq!(bundled.identity().version, NEW);
    assert_eq!(bundled.identity().sha256, package.manifest().payload_sha256);
    assert!(BundledApp::read(&folder.path().join("missing")).is_err());
}

#[tokio::test]
async fn a_device_app_that_matches_gets_nothing() {
    let package = package(1024);
    let mut device = stand_in(Speaks::Same, running(app_of(&package))).await;
    let connection = Connection::new(device.address, DeviceSettings::default())
        .with_device_app(BundledApp::new(package).unwrap());
    let progress = connection.app_update();
    run(connection);

    device.connected().await;
    device.nothing_more().await;
    assert_eq!(*progress.borrow(), AppUpdateProgress::Idle);
}

#[tokio::test]
async fn without_a_bundled_package_nothing_is_sent() {
    let mut device = stand_in(Speaks::Same, running(old_app())).await;
    run(Connection::new(device.address, DeviceSettings::default()));

    device.connected().await;
    device.nothing_more().await;
}

#[tokio::test]
async fn the_progress_follows_the_update_to_done_and_a_reconnect_sends_nothing() {
    let package = package(150 * 1024);
    let mut device = stand_in(Speaks::Same, running(old_app())).await;
    let connection = Connection::new(device.address, DeviceSettings::default())
        .with_device_app(BundledApp::new(package.clone()).unwrap());
    let mut progress = connection.app_update();
    run(connection);
    device.connected().await;
    device.one_update().await;

    device.report(UpdateStatus {
        app_update: AppUpdateState::Trial {
            app: app_of(&package),
        },
        ..running(app_of(&package))
    });
    progress_where(&mut progress, "Checking", |progress| {
        *progress == AppUpdateProgress::Checking { version: NEW }
    })
    .await;
    device.report(running(app_of(&package)));
    progress_where(&mut progress, "Done", |progress| {
        *progress == AppUpdateProgress::Done { version: NEW }
    })
    .await;

    device.drop_connection();
    device.connected().await;
    device.nothing_more().await;
    assert_eq!(*progress.borrow(), AppUpdateProgress::Done { version: NEW });
}

#[tokio::test]
async fn the_progress_shows_the_sending() {
    let package = package(10 * 64 * 1024);
    let mut device = stand_in(Speaks::Same, running(old_app())).await;
    let connection = Connection::new(device.address, DeviceSettings::default())
        .with_device_app(BundledApp::new(package).unwrap());
    let mut progress = connection.app_update();
    run(connection);

    progress_where(&mut progress, "Sending", |progress| {
        matches!(progress, AppUpdateProgress::Sending { version: NEW, .. })
    })
    .await;
    device.connected().await;
    device.one_update().await;
    progress_where(&mut progress, "Sending 100 %", |progress| {
        matches!(progress, AppUpdateProgress::Sending { percent, .. } if percent.get() == 100)
    })
    .await;
}

#[tokio::test]
async fn a_bundled_device_app_reported_rolled_back_is_not_sent_and_shows_failed() {
    let package = package(1024);
    let status = UpdateStatus {
        app_update: AppUpdateState::RolledBack {
            app: app_of(&package),
            reason: RollbackReason::Crashed,
        },
        ..running(old_app())
    };
    let mut device = stand_in(Speaks::Same, status).await;
    let connection = Connection::new(device.address, DeviceSettings::default())
        .with_device_app(BundledApp::new(package).unwrap());
    let mut progress = connection.app_update();
    run(connection);

    device.connected().await;
    device.nothing_more().await;
    let shown = progress_where(&mut progress, "Failed", |progress| {
        matches!(progress, AppUpdateProgress::Failed { .. })
    })
    .await;
    assert_eq!(
        shown,
        AppUpdateProgress::Failed {
            version: NEW,
            kept: Some(OLD),
            reason: UpdateFailure::RolledBack(RollbackReason::Crashed),
        }
    );
}

#[tokio::test]
async fn a_refusal_while_sending_stops_the_chunks() {
    let package = package(200 * 64 * 1024);
    let mut device = stand_in(Speaks::Same, running(old_app())).await;
    let connection = Connection::new(device.address, DeviceSettings::default())
        .with_device_app(BundledApp::new(package).unwrap());
    let mut progress = connection.app_update();
    run(connection);
    device.connected().await;
    let begin = device.next().await;
    assert!(
        matches!(begin, Received::Part(UpdatePart::BeginApp(_))),
        "{begin:?}"
    );

    // The answer to the Begin: the Device daemon has handled one Begin more.
    device.report(UpdateStatus {
        app_update: AppUpdateState::Refused {
            reason: RefusedReason::UntrustedKey,
            app: None,
        },
        begins: 1,
        ..running(old_app())
    });
    progress_where(&mut progress, "Failed", |progress| {
        matches!(progress, AppUpdateProgress::Failed { .. })
    })
    .await;

    let mut chunks = 0;
    while let Ok(Some(received)) = tokio::time::timeout(QUIET, device.received.recv()).await {
        match received {
            Received::Part(UpdatePart::Chunk(_)) => chunks += 1,
            other => panic!("expected only chunks already under way, got {other:?}"),
        }
    }
    assert!(chunks < 200, "every chunk went out");
}

/// The Device daemon reports every refusal anew, also one that otherwise looks
/// like the status before the Begin: only `begins` tells that this one
/// answers the Begin, and the Tray core stops sending.
#[tokio::test]
async fn a_refusal_that_only_counts_one_more_begin_stops_the_chunks() {
    let package = package(200 * 64 * 1024);
    let refused = UpdateStatus {
        app_update: AppUpdateState::Refused {
            reason: RefusedReason::UntrustedKey,
            app: None,
        },
        ..running(old_app())
    };
    let mut device = stand_in(Speaks::Same, refused.clone()).await;
    let connection = Connection::new(device.address, DeviceSettings::default())
        .with_device_app(BundledApp::new(package).unwrap());
    let mut progress = connection.app_update();
    run(connection);
    device.connected().await;
    let begin = device.next().await;
    assert!(
        matches!(begin, Received::Part(UpdatePart::BeginApp(_))),
        "{begin:?}"
    );

    device.report(UpdateStatus {
        begins: 1,
        ..refused
    });
    progress_where(&mut progress, "Failed", |progress| {
        matches!(progress, AppUpdateProgress::Failed { .. })
    })
    .await;

    let mut chunks = 0;
    while let Ok(Some(received)) = tokio::time::timeout(QUIET, device.received.recv()).await {
        match received {
            Received::Part(UpdatePart::Chunk(_)) => chunks += 1,
            other => panic!("expected only chunks already under way, got {other:?}"),
        }
    }
    assert!(chunks < 200, "every chunk went out");
}

/// No memory of a refusal across connections: what the Device reports decides
/// each time, and a refusal that names no package could be anyone's.
#[tokio::test]
async fn after_a_reconnect_the_status_decides_again_and_a_refusal_stops_it_again() {
    let package = package(200 * 64 * 1024);
    let refused = UpdateStatus {
        app_update: AppUpdateState::Refused {
            reason: RefusedReason::UntrustedKey,
            app: None,
        },
        ..running(old_app())
    };
    let mut device = stand_in(Speaks::Same, running(old_app())).await;
    let connection = Connection::new(device.address, DeviceSettings::default())
        .with_device_app(BundledApp::new(package).unwrap());
    run(connection);
    device.connected().await;
    device.next().await;
    device.report(refused.clone());

    device.drop_connection();
    // Chunks of the first connection may still be on their way.
    while !matches!(device.next().await, Received::Connected) {}
    let begin = device.next().await;
    assert!(
        matches!(begin, Received::Part(UpdatePart::BeginApp(_))),
        "{begin:?}"
    );
    device.report(UpdateStatus {
        begins: 1,
        ..refused
    });
    let mut chunks = 0;
    while let Ok(Some(received)) = tokio::time::timeout(QUIET, device.received.recv()).await {
        match received {
            Received::Part(UpdatePart::Chunk(_)) => chunks += 1,
            other => panic!("expected only chunks already under way, got {other:?}"),
        }
    }
    assert!(chunks < 200, "every chunk went out");
}

/// The Device shows a refusal from an earlier try when this Tray app starts
/// sending, and repeats it while the Begin travels (other fields changed):
/// the transfer goes on, and the progress is not cut to "Sending 100 %" or to
/// failed. The package is large enough that the transfer is still under way
/// when the repeated refusal arrives.
#[tokio::test]
async fn an_old_refusal_repeated_before_the_begin_is_handled_does_not_cut_the_transfer() {
    let package = package(200 * 64 * 1024);
    let old_refusal = UpdateStatus {
        app_update: AppUpdateState::Refused {
            reason: RefusedReason::Storage,
            app: Some(app_of(&package)),
        },
        begins: 7,
        ..running(old_app())
    };
    let mut device = stand_in(Speaks::Same, old_refusal.clone()).await;
    let connection = Connection::new(device.address, DeviceSettings::default())
        .with_device_app(BundledApp::new(package.clone()).unwrap());
    let progress = connection.app_update();
    run(connection);
    device.connected().await;
    let begin = device.next().await;
    assert!(
        matches!(begin, Received::Part(UpdatePart::BeginApp(_))),
        "{begin:?}"
    );

    // The same refusal (same `begins`), as the Device daemon sends it when
    // another field changed before it handled the Begin.
    device.report(UpdateStatus {
        installed_app: Some(PackageIdentity {
            version: OLD,
            sha256: Sha256Hash([2; 32]),
        }),
        ..old_refusal
    });

    let mut payload: Vec<u8> = Vec::new();
    loop {
        match device.next().await {
            Received::Part(UpdatePart::Chunk(chunk)) => payload.extend(chunk.as_bytes()),
            Received::Part(UpdatePart::End) => break,
            other => panic!("expected a chunk or the End, got {other:?}"),
        }
    }
    assert_eq!(
        payload.as_slice(),
        package.payload(),
        "the whole package went out"
    );
    assert!(
        !matches!(*progress.borrow(), AppUpdateProgress::Failed { .. }),
        "{:?}",
        *progress.borrow()
    );
}

#[tokio::test]
async fn over_the_update_channel_the_device_gets_the_bundled_app_once() {
    let package = package(150 * 1024);
    let mut device = stand_in(Speaks::Other, running(old_app())).await;
    let connection = Connection::new(device.address, DeviceSettings::default())
        .with_device_app(BundledApp::new(package.clone()).unwrap());
    let mut state = connection.state();
    run(connection);

    device.connected().await;
    assert_eq!(device.one_update().await, package.payload());
    device.nothing_more().await;
    assert_eq!(
        *state.borrow_and_update(),
        ConnectionState::Link(LinkReason::UpdateChannel {
            device_protocol: ProtocolVersion(PROTOCOL_VERSION.0 + 1),
            device_version: SoftwareVersion::new(9, 0, 0),
        })
    );
}
