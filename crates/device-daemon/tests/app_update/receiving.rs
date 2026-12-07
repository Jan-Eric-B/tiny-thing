//! Packages arriving: checked at their Begin and End, staged, and refused
//! with the current Device app left as it was.

use super::*;
use device_daemon::app_update::DEVICE_TARGET;
use device_daemon::{AppUpdateConfig, DaemonConfig, DeviceDaemon};
use device_watchdog::{Notify, Supervisor};
use protocol::local::LOCAL_PROTOCOL_VERSION;
use protocol::{OsUpdateState, RefusedReason};
use std::sync::{Arc, Mutex};
use test_support::{keep_clock_still, start_device_daemon};

#[tokio::test(start_paused = true)]
async fn a_device_daemon_names_its_built_in_device_app_before_any_update() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;

    let status = status_now(daemon.tray_address()).await;

    assert_eq!(status.installed_app, Some(builtin_identity()));
    assert_eq!(status.app_update, AppUpdateState::Idle);
}

#[tokio::test(start_paused = true)]
async fn a_package_with_a_bad_signature_is_refused_and_nothing_changes() {
    let _still = keep_clock_still();
    let daemon = daemon_with_new_app_installed().await;
    let before = snapshot(daemon.app_dir().root());
    let mut head = daemon.package(OTHER_APP, NEW).signed_manifest().to_bytes();
    *head.last_mut().unwrap() ^= 1;
    let mut client = ChannelClient::connect(daemon.tray_address()).await;

    client
        .send(UpdatePart::BeginApp(PackageHead::new(head).unwrap()))
        .await;
    for chunk in chunks(OTHER_APP) {
        client.send(chunk).await;
    }
    client.send(UpdatePart::End).await;

    let status = client.status_where(refused).await;
    assert_eq!(
        status.app_update,
        AppUpdateState::Refused {
            reason: RefusedReason::BadSignature,
            app: None,
        }
    );
    assert_eq!(snapshot(daemon.app_dir().root()), before);
    assert_eq!(current_program(&daemon), NEW_APP);
    assert_eq!(daemon.supervisor().restarts(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_package_that_ends_early_is_refused_as_damaged_and_nothing_changes() {
    let _still = keep_clock_still();
    let daemon = daemon_with_new_app_installed().await;
    let before = snapshot(daemon.app_dir().root());
    let package = daemon.package(OTHER_APP, NEW);
    let mut client = ChannelClient::connect(daemon.tray_address()).await;

    client.send(begin(&package)).await;
    client
        .send(UpdatePart::Chunk(
            UpdateChunk::new(OTHER_APP[..10].to_vec()).unwrap(),
        ))
        .await;
    client.send(UpdatePart::End).await;

    let status = client.status_where(refused).await;
    assert_eq!(
        status.app_update,
        AppUpdateState::Refused {
            reason: RefusedReason::Damaged,
            app: Some(identity(&package)),
        }
    );
    wait_until(|| staged_files(&daemon) == 0).await;
    assert_eq!(snapshot(daemon.app_dir().root()), before);
}

#[tokio::test(start_paused = true)]
async fn packages_the_device_cannot_use_are_refused_before_their_payload() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let trusted = daemon.signing_key().clone();
    let foreign = SigningKey::from_bytes(&[9; 32]);
    // The package is named once its signature is checked.
    let cases = [
        (
            package_with(&foreign, NEW_APP, DEVICE_TARGET, LOCAL_PROTOCOL_VERSION),
            RefusedReason::UntrustedKey,
            false,
        ),
        (
            package_with(
                &trusted,
                NEW_APP,
                "x86_64-unknown-linux-musl",
                LOCAL_PROTOCOL_VERSION,
            ),
            RefusedReason::WrongTarget,
            true,
        ),
        (
            package_with(
                &trusted,
                NEW_APP,
                DEVICE_TARGET,
                LocalProtocolVersion(LOCAL_PROTOCOL_VERSION.0 + 1),
            ),
            RefusedReason::LocalProtocol,
            true,
        ),
    ];
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    client.status().await;

    for (package, reason, named) in cases {
        client.send(begin(&package)).await;
        let status = client.status_where(refused).await;
        assert_eq!(
            status.app_update,
            AppUpdateState::Refused {
                reason,
                app: named.then(|| identity(&package)),
            }
        );
    }
    client
        .send(UpdatePart::BeginApp(
            PackageHead::new(b"junk".to_vec()).unwrap(),
        ))
        .await;
    assert_eq!(
        client.status_where(refused).await.app_update,
        AppUpdateState::Refused {
            reason: RefusedReason::Malformed,
            app: None,
        }
    );
    assert_eq!(staged_files(&daemon), 0);
}

/// Every Begin, accepted or refused, counts before its answer goes out: so
/// the answer always differs from the status before it and is sent, also
/// the same refusal twice (ADR-0009).
#[tokio::test(start_paused = true)]
async fn every_begin_is_counted_and_answered_also_with_the_same_refusal() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let before = client.status().await.begins;
    let junk = || UpdatePart::BeginApp(PackageHead::new(b"junk".to_vec()).unwrap());
    let malformed = AppUpdateState::Refused {
        reason: RefusedReason::Malformed,
        app: None,
    };

    client.send(junk()).await;
    let first = client.status().await;
    client.send(junk()).await;
    let second = client.status().await;
    client.send(begin(&daemon.package(NEW_APP, NEW))).await;
    let accepted = client.status().await;
    client
        .send(UpdatePart::BeginOs(PackageHead::new(vec![0; 100]).unwrap()))
        .await;
    let os = client
        .status_where(|status| status.os_update != OsUpdateState::Idle)
        .await;

    assert_eq!(
        (first.app_update, first.begins),
        (malformed, before.wrapping_add(1))
    );
    assert_eq!(
        (second.app_update, second.begins),
        (malformed, before.wrapping_add(2))
    );
    assert_eq!(
        (accepted.app_update, accepted.begins),
        (AppUpdateState::Receiving, before.wrapping_add(3))
    );
    assert_eq!(os.begins, before.wrapping_add(4));
}

#[tokio::test(start_paused = true)]
async fn a_chunk_without_a_begin_is_out_of_order() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let mut client = ChannelClient::connect(daemon.tray_address()).await;

    client.send(chunks(NEW_APP).next().unwrap()).await;

    assert_eq!(
        client.status_where(refused).await.app_update,
        AppUpdateState::Refused {
            reason: RefusedReason::OutOfOrder,
            app: None,
        }
    );
}

#[tokio::test(start_paused = true)]
async fn a_connection_dropped_mid_transfer_leaves_nothing_staged() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let program = vec![7; 3 * MAX_UPDATE_CHUNK];
    let package = daemon.package(&program, NEW);
    let mut client = ChannelClient::connect(daemon.tray_address()).await;

    client.send(begin(&package)).await;
    client.send(chunks(&program).next().unwrap()).await;
    client
        .status_where(|status| status.app_update == AppUpdateState::Receiving)
        .await;
    wait_until(|| staged_files(&daemon) == 1).await;
    drop(client);

    wait_until(|| staged_files(&daemon) == 0).await;
    let status = status_now(daemon.tray_address()).await;
    assert_eq!(status.app_update, AppUpdateState::Idle);
    assert_eq!(status.installed_app, Some(builtin_identity()));
    assert_eq!(daemon.supervisor().restarts(), 0);
}

#[tokio::test(start_paused = true)]
async fn an_os_update_is_refused_as_unsupported() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let mut client = ChannelClient::connect(daemon.tray_address()).await;

    client
        .send(UpdatePart::BeginOs(PackageHead::new(vec![0; 100]).unwrap()))
        .await;
    client.send(chunks(NEW_APP).next().unwrap()).await;
    client.send(UpdatePart::End).await;

    let status = client
        .status_where(|status| status.os_update != OsUpdateState::Idle)
        .await;
    assert_eq!(
        status.os_update,
        OsUpdateState::Refused {
            reason: RefusedReason::Unsupported,
            os: None,
        }
    );
    // Its parts are not taken for an App update's.
    assert_eq!(status.app_update, AppUpdateState::Idle);
}

#[tokio::test(start_paused = true)]
async fn a_device_daemon_without_app_updates_refuses_them_as_unsupported() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon().await;
    let package = app_package::build(
        NEW_APP.to_vec(),
        AppInfo {
            version: NEW,
            target: DEVICE_TARGET.to_owned(),
            local_protocol: LOCAL_PROTOCOL_VERSION,
        },
        &SigningKey::from_bytes(&[1; 32]),
    );
    let mut client = ChannelClient::connect(daemon.tray_address).await;
    assert_eq!(client.status().await, UpdateStatus::default());

    client.send_package(&package).await;

    let status = client.status_where(refused).await;
    assert_eq!(
        status.app_update,
        AppUpdateState::Refused {
            reason: RefusedReason::Unsupported,
            app: None,
        }
    );
    // Counted too, though nothing stands behind the refusal.
    assert_eq!(status.begins, 1);
}

#[tokio::test(start_paused = true)]
async fn an_app_update_travels_in_a_session_too() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(NEW_APP, NEW);
    daemon.supervisor().script(NEW_APP, StandIn::Good(NEW));
    let (read, write) = TcpStream::connect(daemon.tray_address())
        .await
        .unwrap()
        .into_split();
    let mut reader = MessageReader::<_, DeviceMessage>::new(read);
    let mut writer = MessageWriter::<_, TrayMessage>::new(write);
    let exchanged = Handshake::current(SoftwareVersion::new(0, 1, 0))
        .exchange(&mut reader, &mut writer)
        .await
        .unwrap();
    assert!(matches!(exchanged, Exchanged::Session(_)));

    let mut parts = vec![begin(&package)];
    parts.extend(chunks(package.payload()));
    parts.push(UpdatePart::End);
    for part in parts {
        writer.send(&TrayMessage::Update(part)).await.unwrap();
    }

    loop {
        let message = tokio::time::timeout(PATIENCE, reader.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let DeviceMessage::Status(status) = message
            && trial_started(&status.update)
        {
            assert_eq!(status.update.installed_app, Some(identity(&package)));
            break;
        }
    }
    assert_eq!(current_program(&daemon), NEW_APP);
}

/// A Begin in a session is counted and answered like one over the update
/// channel, also when it is the same refusal twice.
#[tokio::test(start_paused = true)]
async fn a_begin_in_a_session_is_counted_and_answered_also_with_the_same_refusal() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let (read, write) = TcpStream::connect(daemon.tray_address())
        .await
        .unwrap()
        .into_split();
    let mut reader = MessageReader::<_, DeviceMessage>::new(read);
    let mut writer = MessageWriter::<_, TrayMessage>::new(write);
    let exchanged = Handshake::current(SoftwareVersion::new(0, 1, 0))
        .exchange(&mut reader, &mut writer)
        .await
        .unwrap();
    assert!(matches!(exchanged, Exchanged::Session(_)));
    // The next status of the Device daemon that counts other than `begins`.
    let mut next_begins = async |not: u32| loop {
        let message = tokio::time::timeout(PATIENCE, reader.recv())
            .await
            .expect("no status from the Device daemon")
            .unwrap()
            .expect("the Device daemon closed the session");
        if let DeviceMessage::Status(status) = message
            && status.update.begins != not
        {
            return status.update;
        }
    };
    let before = next_begins(u32::MAX).await.begins;
    let junk = || {
        TrayMessage::Update(UpdatePart::BeginApp(
            PackageHead::new(b"junk".to_vec()).unwrap(),
        ))
    };
    let malformed = AppUpdateState::Refused {
        reason: RefusedReason::Malformed,
        app: None,
    };

    writer.send(&junk()).await.unwrap();
    let first = next_begins(before).await;
    writer.send(&junk()).await.unwrap();
    let second = next_begins(first.begins).await;

    assert_eq!(
        (first.app_update, first.begins),
        (malformed, before.wrapping_add(1))
    );
    assert_eq!(
        (second.app_update, second.begins),
        (malformed, before.wrapping_add(2))
    );
}

/// Counts heartbeats, with the real time between them.
#[derive(Default)]
struct BeatLog {
    beats: Mutex<Vec<std::time::Instant>>,
}

impl Notify for BeatLog {
    fn ready(&self) {}

    fn heartbeat(&self) {
        self.beats.lock().unwrap().push(std::time::Instant::now());
    }
}

/// The Device daemon runs on one thread (ticket 20): writing and hashing a
/// Device app of the real size must not hold up its watchdog heartbeat.
#[test]
fn the_watchdog_heartbeat_keeps_beating_while_a_large_package_arrives() {
    let runtime = device_daemon::runtime().unwrap();
    runtime.block_on(async {
        let folder = test_support::TempFolder::new("app-update-heartbeat");
        let builtin = folder.path().join("builtin");
        std::fs::write(&builtin, BUILTIN_APP).unwrap();
        let key = SigningKey::from_bytes(&[3; 32]);
        let config = AppUpdateConfig::new(
            device_daemon::AppDir::new(folder.path().join("opt"), builtin),
            app_package::TrustedKeys::from_keys([key.verifying_key()]),
            Arc::new(device_daemon::NoSupervisor),
        );
        let beats = Arc::new(BeatLog::default());
        let every = Duration::from_millis(20);
        let loopback = SocketAddr::from(([127, 0, 0, 1], 0));
        let daemon = DeviceDaemon::bind(&DaemonConfig {
            tray_address: loopback,
            tray_interface: None,
            app_address: loopback,
        })
        .await
        .unwrap()
        .with_app_updates(config)
        .with_supervisor(Supervisor::new(beats.clone(), Some(every)));
        let address = daemon.tray_address().unwrap();
        let updates = daemon.app_updates().unwrap();
        let _daemon = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(daemon.run()));
        updates.opened().await;
        // About the size of the Device app without its fonts.
        let program: Vec<u8> = (0..13_000_000_u32).map(|n| (n % 251) as u8).collect();
        let package = app_package::build(
            program,
            AppInfo {
                version: NEW,
                target: DEVICE_TARGET.to_owned(),
                local_protocol: LOCAL_PROTOCOL_VERSION,
            },
            &key,
        );
        let mut client = ChannelClient::connect(address).await;
        let started = std::time::Instant::now();

        client.send_package(&package).await;
        client.status_where(trial_started).await;

        let finished = std::time::Instant::now();
        let beats = beats.beats.lock().unwrap().clone();
        let during: Vec<_> = beats
            .iter()
            .filter(|at| **at >= started && **at <= finished)
            .collect();
        let longest_gap = during
            .windows(2)
            .map(|pair| *pair[1] - *pair[0])
            .max()
            .unwrap_or_default();
        assert!(
            during.len() >= 2,
            "too few heartbeats while the package arrived"
        );
        assert!(
            longest_gap < Duration::from_millis(500),
            "the heartbeat stalled for {longest_gap:?}"
        );
    });
}
