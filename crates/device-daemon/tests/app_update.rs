//! App updates on the Device daemon (Seam 2): a raw Tray app client sends
//! packages over the update channel (or in a session), a fake systemd starts
//! scripted stand-in Device apps on the local socket, and the clock is paused
//! and kept still, so the trial's 30 and 60 seconds pass only when a test
//! moves it.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use app_package::{AppInfo, Package, SigningKey};
use device_daemon::app_update::DEVICE_TARGET;
use device_daemon::{AppUpdateConfig, AppUpdates, DaemonConfig, DeviceDaemon};
use device_watchdog::{Notify, Supervisor};
use protocol::local::{LOCAL_PROTOCOL_VERSION, LocalProtocolVersion};
use protocol::{
    AppUpdateState, DeviceMessage, DeviceUpdateMessage, Exchanged, Handshake, MAX_UPDATE_CHUNK,
    MessageReader, MessageWriter, OsUpdateState, PROTOCOL_VERSION, PackageHead, PackageIdentity,
    ProtocolVersion, RefusedReason, RollbackReason, Sha256Hash, SoftwareVersion, TrayMessage,
    TrayUpdateMessage, UPDATE_CHANNEL_VERSION, UpdateChunk, UpdatePart, UpdateStatus,
};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use test_support::{
    AppUpdateDaemon, BUILTIN_APP, PATIENCE, StandIn, advance_and_settle, keep_clock_still,
    start_device_daemon, start_device_daemon_with_app_updates,
};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

const NEW: SoftwareVersion = SoftwareVersion::new(0, 3, 0);
const NEW_APP: &[u8] = b"the new Device app, version 0.3.0";
const OTHER_APP: &[u8] = b"another Device app, version 0.4.0";

/// A Tray app at another protocol version: Handshake, then the update
/// channel only.
struct ChannelClient {
    reader: MessageReader<OwnedReadHalf, DeviceUpdateMessage>,
    writer: MessageWriter<OwnedWriteHalf, TrayUpdateMessage>,
}

impl ChannelClient {
    async fn connect(address: SocketAddr) -> Self {
        let (read, write) = TcpStream::connect(address).await.unwrap().into_split();
        let mut reader = MessageReader::<_, DeviceMessage>::new(read);
        let mut writer = MessageWriter::<_, TrayMessage>::new(write);
        let newer = Handshake {
            protocol_version: ProtocolVersion(PROTOCOL_VERSION.0 + 1),
            update_channel: UPDATE_CHANNEL_VERSION,
            software_version: SoftwareVersion::new(9, 9, 9),
        };
        let exchanged = newer.exchange(&mut reader, &mut writer).await.unwrap();
        assert!(matches!(exchanged, Exchanged::UpdateChannel(_)));
        Self {
            reader: reader.retype(),
            writer: writer.retype(),
        }
    }

    async fn send(&mut self, part: UpdatePart) {
        self.writer
            .send(&TrayUpdateMessage::Update(part))
            .await
            .unwrap();
    }

    async fn send_package(&mut self, package: &Package) {
        self.send(begin(package)).await;
        for chunk in chunks(package.payload()) {
            self.send(chunk).await;
        }
        self.send(UpdatePart::End).await;
    }

    /// The next status the Device daemon sends.
    async fn status(&mut self) -> UpdateStatus {
        loop {
            let message = tokio::time::timeout(PATIENCE, self.reader.recv())
                .await
                .expect("no status from the Device daemon")
                .unwrap()
                .expect("the Device daemon closed the update channel");
            if let DeviceUpdateMessage::Status(status) = message {
                return status;
            }
        }
    }

    /// The first status that `wanted` accepts.
    async fn status_where(&mut self, wanted: impl Fn(&UpdateStatus) -> bool) -> UpdateStatus {
        loop {
            let status = self.status().await;
            if wanted(&status) {
                return status;
            }
        }
    }
}

fn begin(package: &Package) -> UpdatePart {
    UpdatePart::BeginApp(PackageHead::new(package.signed_manifest().to_bytes()).unwrap())
}

fn chunks(payload: &[u8]) -> impl Iterator<Item = UpdatePart> + '_ {
    payload
        .chunks(MAX_UPDATE_CHUNK)
        .map(|chunk| UpdatePart::Chunk(UpdateChunk::new(chunk.to_vec()).unwrap()))
}

/// The update status as a Tray app connecting now gets it.
async fn status_now(address: SocketAddr) -> UpdateStatus {
    ChannelClient::connect(address).await.status().await
}

/// The first status `wanted` accepts that a Tray app connecting now gets,
/// the clock kept still: for what the Device daemon does once a timer has
/// run out, which takes it a moment of real time (writing to the disk).
async fn status_soon(address: SocketAddr, wanted: impl Fn(&UpdateStatus) -> bool) -> UpdateStatus {
    ChannelClient::connect(address)
        .await
        .status_where(wanted)
        .await
}

fn idle(status: &UpdateStatus) -> bool {
    status.app_update == AppUpdateState::Idle
}

fn identity(package: &Package) -> PackageIdentity {
    PackageIdentity {
        version: package.manifest().version,
        sha256: package.manifest().payload_sha256,
    }
}

fn package_with(
    key: &SigningKey,
    program: &[u8],
    target: &str,
    local_protocol: LocalProtocolVersion,
) -> Package {
    Package::build(
        program.to_vec(),
        AppInfo {
            version: NEW,
            target: target.to_owned(),
            local_protocol,
        },
        key,
    )
}

fn trial(status: &UpdateStatus) -> bool {
    matches!(status.app_update, AppUpdateState::Trial { .. })
}

fn rolled_back(status: &UpdateStatus) -> bool {
    matches!(status.app_update, AppUpdateState::RolledBack { .. })
}

fn refused(status: &UpdateStatus) -> bool {
    matches!(status.app_update, AppUpdateState::Refused { .. })
}

fn builtin_identity() -> PackageIdentity {
    use sha2::{Digest, Sha256};
    PackageIdentity {
        version: device_daemon::DEVICE_DAEMON_VERSION,
        sha256: Sha256Hash(Sha256::digest(BUILTIN_APP).into()),
    }
}

/// Every file under `root` with its bytes (a link as what it points to).
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            let path = entry.path();
            let key = path.strip_prefix(root).unwrap().to_path_buf();
            if kind.is_symlink() {
                let target = std::fs::read_link(&path).unwrap();
                files.insert(key, target.to_string_lossy().as_bytes().to_vec());
            } else if kind.is_dir() {
                folders.push(path);
            } else {
                files.insert(key, std::fs::read(&path).unwrap());
            }
        }
    }
    files
}

fn staged_files(daemon: &AppUpdateDaemon) -> usize {
    std::fs::read_dir(daemon.app_dir().staging())
        .map(Iterator::count)
        .unwrap_or(0)
}

fn current_program(daemon: &AppUpdateDaemon) -> Vec<u8> {
    std::fs::read(daemon.app_dir().current_program()).unwrap()
}

/// Moves a still clock on one second at a time.
async fn seconds_pass(seconds: u64) {
    for _ in 0..seconds {
        advance_and_settle(Duration::from_secs(1)).await;
    }
}

/// A daemon with `NEW_APP` installed and past its trial.
async fn daemon_with_new_app_installed() -> AppUpdateDaemon {
    let daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(NEW_APP, NEW);
    daemon.supervisor().script(NEW_APP, StandIn::Good(NEW));
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    client.send_package(&package).await;
    client.status_where(trial).await;
    drop(client);
    seconds_pass(32).await;
    status_soon(daemon.tray_address(), idle).await;
    daemon
}

#[tokio::test(start_paused = true)]
async fn a_device_daemon_names_its_built_in_device_app_before_any_update() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;

    let status = status_now(daemon.tray_address()).await;

    assert_eq!(status.installed_app, Some(builtin_identity()));
    assert_eq!(status.app_update, AppUpdateState::Idle);
}

#[tokio::test(start_paused = true)]
async fn a_valid_package_is_installed_started_on_trial_and_then_kept() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(NEW_APP, NEW);
    daemon.supervisor().script(NEW_APP, StandIn::Good(NEW));
    let mut client = ChannelClient::connect(daemon.tray_address()).await;

    client.send_package(&package).await;

    let on_trial = client.status_where(trial).await;
    assert_eq!(
        on_trial.app_update,
        AppUpdateState::Trial {
            app: identity(&package)
        }
    );
    assert_eq!(on_trial.installed_app, Some(identity(&package)));
    assert_eq!(daemon.supervisor().restarts(), 1);
    assert_eq!(current_program(&daemon), NEW_APP);
    drop(client);

    seconds_pass(25).await;
    assert!(trial(&status_now(daemon.tray_address()).await));
    seconds_pass(7).await;
    let kept = status_soon(daemon.tray_address(), idle).await;
    assert_eq!(kept.installed_app, Some(identity(&package)));
    assert_eq!(current_program(&daemon), NEW_APP);
    assert_eq!(staged_files(&daemon), 0);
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
        // Each case's reason differs from the one before, so each is news.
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
async fn a_device_app_that_crashes_on_start_is_rolled_back_and_never_taken_again() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(NEW_APP, NEW);
    daemon
        .supervisor()
        .script(NEW_APP, StandIn::CrashesOnStart(NEW));
    let mut client = ChannelClient::connect(daemon.tray_address()).await;

    client.send_package(&package).await;

    let status = client.status_where(rolled_back).await;
    assert_eq!(
        status.app_update,
        AppUpdateState::RolledBack {
            app: identity(&package),
            reason: RollbackReason::Crashed
        }
    );
    assert_eq!(status.installed_app, Some(builtin_identity()));
    assert_eq!(current_program(&daemon), BUILTIN_APP);
    assert_eq!(
        daemon.supervisor().started(),
        [
            StandIn::Good(device_daemon::DEVICE_DAEMON_VERSION),
            StandIn::CrashesOnStart(NEW),
            StandIn::Good(device_daemon::DEVICE_DAEMON_VERSION),
        ]
    );

    client.send(begin(&package)).await;
    assert_eq!(
        client.status_where(refused).await.app_update,
        AppUpdateState::Refused {
            reason: RefusedReason::FailedBefore,
            app: Some(identity(&package)),
        }
    );
}

#[tokio::test(start_paused = true)]
async fn a_rollback_goes_back_to_the_device_app_before_and_survives_a_restart() {
    let _still = keep_clock_still();
    let mut daemon = daemon_with_new_app_installed().await;
    let other = daemon.package(OTHER_APP, SoftwareVersion::new(0, 4, 0));
    daemon.supervisor().script(
        OTHER_APP,
        StandIn::CrashesOnStart(SoftwareVersion::new(0, 4, 0)),
    );
    let mut client = ChannelClient::connect(daemon.tray_address()).await;

    client.send_package(&other).await;
    client.status_where(rolled_back).await;
    drop(client);
    daemon.restart().await;

    let status = status_now(daemon.tray_address()).await;
    assert_eq!(current_program(&daemon), NEW_APP);
    assert_eq!(status.installed_app.map(|app| app.version), Some(NEW));
    assert!(rolled_back(&status));
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    client.send(begin(&other)).await;
    assert_eq!(
        client.status_where(refused).await.app_update,
        AppUpdateState::Refused {
            reason: RefusedReason::FailedBefore,
            app: Some(identity(&other)),
        }
    );
}

#[tokio::test(start_paused = true)]
async fn a_device_app_that_hangs_is_rolled_back_at_60_seconds() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(NEW_APP, NEW);
    daemon.supervisor().script(NEW_APP, StandIn::Hangs);
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    client.send_package(&package).await;
    client.status_where(trial).await;
    drop(client);

    advance_and_settle(Duration::from_secs(59)).await;
    assert!(trial(&status_now(daemon.tray_address()).await));
    advance_and_settle(Duration::from_secs(1)).await;

    let status = status_soon(daemon.tray_address(), rolled_back).await;
    assert_eq!(
        status.app_update,
        AppUpdateState::RolledBack {
            app: identity(&package),
            reason: RollbackReason::NeverHealthy
        }
    );
    assert_eq!(current_program(&daemon), BUILTIN_APP);
}

#[tokio::test(start_paused = true)]
async fn a_device_app_that_never_draws_is_rolled_back() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(NEW_APP, NEW);
    daemon
        .supervisor()
        .script(NEW_APP, StandIn::NeverDrawn(NEW));
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    client.send_package(&package).await;
    client.status_where(trial).await;
    drop(client);

    seconds_pass(59).await;
    assert!(trial(&status_now(daemon.tray_address()).await));
    seconds_pass(1).await;

    assert_eq!(
        status_soon(daemon.tray_address(), rolled_back)
            .await
            .app_update,
        AppUpdateState::RolledBack {
            app: identity(&package),
            reason: RollbackReason::NeverHealthy
        }
    );
}

#[tokio::test(start_paused = true)]
async fn a_trial_interrupted_by_a_device_daemon_restart_resumes() {
    let _still = keep_clock_still();
    let mut daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(NEW_APP, NEW);
    daemon.supervisor().script(NEW_APP, StandIn::Good(NEW));
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    client.send_package(&package).await;
    client.status_where(trial).await;
    drop(client);
    seconds_pass(10).await;

    daemon.restart().await;

    assert!(trial(&status_now(daemon.tray_address()).await));
    // A fresh window: 30 seconds from the Device app's new link.
    seconds_pass(25).await;
    assert!(trial(&status_now(daemon.tray_address()).await));
    seconds_pass(7).await;
    let status = status_soon(daemon.tray_address(), idle).await;
    assert_eq!(status.installed_app, Some(identity(&package)));
    assert_eq!(current_program(&daemon), NEW_APP);
}

#[tokio::test(start_paused = true)]
async fn the_third_interruption_of_a_trial_rolls_it_back() {
    let _still = keep_clock_still();
    let mut daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(NEW_APP, NEW);
    daemon.supervisor().script(NEW_APP, StandIn::Good(NEW));
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    client.send_package(&package).await;
    client.status_where(trial).await;
    drop(client);

    daemon.restart().await;
    daemon.restart().await;
    assert!(trial(&status_now(daemon.tray_address()).await));
    daemon.restart().await;

    let status = status_now(daemon.tray_address()).await;
    assert_eq!(
        status.app_update,
        AppUpdateState::RolledBack {
            app: identity(&package),
            reason: RollbackReason::Interrupted
        }
    );
    assert_eq!(status.installed_app, Some(builtin_identity()));
    assert_eq!(current_program(&daemon), BUILTIN_APP);
}

#[tokio::test(start_paused = true)]
async fn a_begin_during_a_trial_is_refused_as_busy() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    daemon.supervisor().script(NEW_APP, StandIn::Good(NEW));
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    client.send_package(&daemon.package(NEW_APP, NEW)).await;
    client.status_where(trial).await;

    let other = daemon.package(OTHER_APP, NEW);
    client.send(begin(&other)).await;

    assert_eq!(
        client.status_where(refused).await.app_update,
        AppUpdateState::Refused {
            reason: RefusedReason::Busy,
            app: Some(identity(&other)),
        }
    );
    assert_eq!(current_program(&daemon), NEW_APP);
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
    let package = Package::build(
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

    assert_eq!(
        client.status_where(refused).await.app_update,
        AppUpdateState::Refused {
            reason: RefusedReason::Unsupported,
            app: None,
        }
    );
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
            && trial(&status.update)
        {
            assert_eq!(status.update.installed_app, Some(identity(&package)));
            break;
        }
    }
    assert_eq!(current_program(&daemon), NEW_APP);
}

/// Waits, in real time and with the clock still, until `done`.
async fn wait_until(done: impl Fn() -> bool) {
    let start = std::time::Instant::now();
    while !done() {
        assert!(start.elapsed() < PATIENCE, "waited in vain");
        tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(10)))
            .await
            .unwrap();
    }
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
        .with_app_updates(AppUpdates::open(config).await.unwrap())
        .with_supervisor(Supervisor::new(beats.clone(), Some(every)));
        let address = daemon.tray_address().unwrap();
        let _daemon = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(daemon.run()));
        // About the size of the Device app without its fonts.
        let program: Vec<u8> = (0..13_000_000_u32).map(|n| (n % 251) as u8).collect();
        let package = Package::build(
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
        client.status_where(trial).await;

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
