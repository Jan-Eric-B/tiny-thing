//! App updates on the Device daemon (Seam 2): a raw Tray app client sends
//! packages over the update channel (or in a session), a fake systemd starts
//! scripted stand-in Device apps on the local socket, and the clock is paused
//! and kept still, so the trial's 30 and 60 seconds pass only when a test
//! moves it.
//!
//! - `receiving`: packages arriving, checked and refused.
//! - `trial`: a new Device app on trial, kept or rolled back.
//! - `recovery`: the Device daemon stopped and started again during an App
//!   update, and a `state` it cannot read.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

mod receiving;
mod recovery;
mod trial;

use app_package::{AppInfo, Package, SigningKey};
use protocol::local::LocalProtocolVersion;
use protocol::{
    AppUpdateState, DeviceMessage, DeviceUpdateMessage, Exchanged, Handshake, MAX_UPDATE_CHUNK,
    MessageReader, MessageWriter, PROTOCOL_VERSION, PackageHead, PackageIdentity, ProtocolVersion,
    Sha256Hash, SoftwareVersion, TrayMessage, TrayUpdateMessage, UPDATE_CHANNEL_VERSION,
    UpdateChunk, UpdatePart, UpdateStatus,
};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;
use test_support::{
    AppUpdateDaemon, BUILTIN_APP, PATIENCE, StandIn, advance_and_settle,
    start_device_daemon_with_app_updates,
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

    /// The answer to the Begin just sent, when the status before it counted
    /// `before` Begins.
    async fn answer(&mut self, before: u32) -> UpdateStatus {
        self.status_where(|status| status.begins > before).await
    }

    /// Fails if a status answers a Begin (counts more than `before`) within
    /// a while of real time, the clock kept still.
    async fn no_answer_for_a_while(&mut self, before: u32) {
        let pause = tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(300)));
        tokio::pin!(pause);
        loop {
            tokio::select! {
                _ = &mut pause => return,
                // Cancel-safe.
                message = self.reader.recv() => {
                    if let Some(DeviceUpdateMessage::Status(status)) = message.unwrap() {
                        assert_eq!(status.begins, before, "a Begin answered: {status:?}");
                    }
                }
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

fn trial(status: &UpdateStatus) -> bool {
    matches!(status.app_update, AppUpdateState::Trial { .. })
}

/// On trial, and the Device app on trial is the one installed: the new
/// Device app was started (the status shows the trial from the moment the
/// install starts, ADR-0009).
fn trial_started(status: &UpdateStatus) -> bool {
    matches!(status.app_update, AppUpdateState::Trial { app } if status.installed_app == Some(app))
}

fn rolled_back(status: &UpdateStatus) -> bool {
    matches!(status.app_update, AppUpdateState::RolledBack { .. })
}

fn refused(status: &UpdateStatus) -> bool {
    matches!(status.app_update, AppUpdateState::Refused { .. })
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
    app_package::build(
        program.to_vec(),
        AppInfo {
            version: NEW,
            target: target.to_owned(),
            local_protocol,
        },
        key,
    )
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
    client.status_where(trial_started).await;
    drop(client);
    seconds_pass(32).await;
    status_soon(daemon.tray_address(), idle).await;
    daemon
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
