//! OS updates on the Device daemon (Seam 2): a raw Tray app client sends OS
//! packages over the update channel, a fake boot ([`FakeBoot`]) holds the
//! boot environment and the Slots' partitions as files, and a fake rebooter
//! counts reboots (a test reboots the fake boot itself). The clock is paused
//! and kept still, as in the App update tests that share the Device daemon.
//!
//! - `writing`: a package written into the inactive Slot, read back,
//!   switched to and rebooted into; damaged or abandoned on the way.
//! - `refusals`: heads refused at the Begin.
//! - `busy`: App and OS updates refusing each other.
//! - `confirm`: the Slot rebooted into on trial, Confirmed or given up, and
//!   one that never runs the Device daemon.
//! - `start`: what every start makes of the boot: a reset boot environment,
//!   a Flash, a reboot still pending, a Begin while the start runs, and the
//!   status it publishes.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

mod busy;
mod confirm;
mod refusals;
mod start;
mod writing;

use os_package::OsPackage;
use protocol::{
    DeviceMessage, DeviceUpdateMessage, Exchanged, Handshake, MAX_UPDATE_CHUNK, MessageReader,
    MessageWriter, OsUpdateState, PROTOCOL_VERSION, PackageHead, PackageIdentity, ProtocolVersion,
    Slot, SoftwareVersion, TrayMessage, TrayUpdateMessage, UPDATE_CHANNEL_VERSION, UpdateChunk,
    UpdatePart, UpdateStatus,
};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::Duration;
use test_support::{
    AppUpdateDaemon, FAKE_BOOT_PARTITION, FakeBoot, PATIENCE, start_device_daemon_with_os_updates,
};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

const NEW_OS: SoftwareVersion = SoftwareVersion::new(0, 2, 0);

/// A boot image: 20 KiB, its last block not zero (nothing to trim).
fn boot_image() -> Vec<u8> {
    (0..20 * 1024).map(|at| (at % 251) as u8 | 1).collect()
}

/// A root image: 100 KiB, so a package spans two chunks and the first one
/// holds the whole boot image and the start of the root image.
fn root_image() -> Vec<u8> {
    (0..100 * 1024).map(|at| (at % 241) as u8 ^ 0x5a).collect()
}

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

    async fn send_os(&mut self, package: &OsPackage) {
        self.send_os_payload(package, package.payload()).await;
    }

    /// `package`'s head, then `payload` in chunks, then the End.
    async fn send_os_payload(&mut self, package: &OsPackage, payload: &[u8]) {
        self.send(begin_os(package)).await;
        for chunk in chunks(payload) {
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
}

fn begin_os(package: &OsPackage) -> UpdatePart {
    UpdatePart::BeginOs(PackageHead::new(package.signed_manifest().to_bytes()).unwrap())
}

fn chunks(payload: &[u8]) -> impl Iterator<Item = UpdatePart> + '_ {
    payload
        .chunks(MAX_UPDATE_CHUNK)
        .map(|chunk| UpdatePart::Chunk(UpdateChunk::new(chunk.to_vec()).unwrap()))
}

/// The first status `wanted` accepts that a Tray app connecting now gets.
async fn status_soon(address: SocketAddr, wanted: impl Fn(&UpdateStatus) -> bool) -> UpdateStatus {
    ChannelClient::connect(address)
        .await
        .status_where(wanted)
        .await
}

fn os_identity(package: &OsPackage) -> PackageIdentity {
    PackageIdentity {
        version: package.manifest().version,
        sha256: package.manifest().identity_sha256(),
    }
}

fn installed(status: &UpdateStatus) -> bool {
    matches!(status.os_update, OsUpdateState::Installed { .. })
}

/// The bytes of `slot`'s `part`.
fn partition(boot: &FakeBoot, part: device_daemon::os_update::SlotPart, slot: Slot) -> Vec<u8> {
    std::fs::read(boot.partition(part, slot)).unwrap()
}

/// Every partition's bytes.
fn partitions(boot: &FakeBoot) -> BTreeMap<String, Vec<u8>> {
    use device_daemon::os_update::SlotPart;
    let mut all = BTreeMap::new();
    for slot in [Slot::A, Slot::B] {
        for part in [SlotPart::Boot, SlotPart::Root] {
            all.insert(format!("{part:?} {slot}"), partition(boot, part, slot));
        }
    }
    all
}

/// The boot partition `image` and zeros to its end.
fn boot_partition_holding(image: &[u8]) -> Vec<u8> {
    let mut whole = image.to_vec();
    whole.resize(FAKE_BOOT_PARTITION, 0);
    whole
}

/// A Device Flashed and booted, whose boot environment names Slot A, as it
/// does once a Device daemon has kept it: a Begin's `before_writing` then
/// changes nothing in it.
async fn daemon_on_slot_a() -> AppUpdateDaemon {
    let boot = FakeBoot::flashed();
    boot.set(&[("slot_active", "a")]);
    start_device_daemon_with_os_updates(boot).await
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

impl ChannelClient {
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

/// Moves a still clock on one second at a time.
async fn seconds_pass(seconds: u64) {
    for _ in 0..seconds {
        test_support::advance_and_settle(Duration::from_secs(1)).await;
    }
}

/// Sends a good package of [`NEW_OS`] from the Slot that booted into the
/// other one, and waits until the Device daemon has switched and asked for
/// its reboot: the package, its identity and the Slot written. The Slot
/// states [`NEW_OS`] in its os-release once it boots.
async fn update(daemon: &AppUpdateDaemon) -> (OsPackage, PackageIdentity, Slot) {
    let package = daemon.os_package(NEW_OS, &boot_image(), &root_image());
    let os = os_identity(&package);
    let target = match daemon.boot().booted() {
        Slot::A => Slot::B,
        Slot::B => Slot::A,
    };
    let reboots = daemon.rebooter().reboots();
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    client.send_os(&package).await;
    client.status_where(installed).await;
    wait_until(|| daemon.rebooter().reboots() == reboots + 1).await;
    daemon.boot().set_os_version(target, &NEW_OS.to_string());
    (package, os, target)
}

/// A status Tray app connecting now gets.
async fn status_now(address: SocketAddr) -> UpdateStatus {
    ChannelClient::connect(address).await.status().await
}

fn on_trial(status: &UpdateStatus) -> bool {
    matches!(status.os_update, OsUpdateState::Trial { .. })
}

fn confirmed(status: &UpdateStatus) -> bool {
    matches!(status.os_update, OsUpdateState::Confirmed { .. })
}
