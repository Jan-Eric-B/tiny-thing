//! The update channel: the small protocol that carries Device updates, frozen
//! so that it still works between a Tray app and a Device daemon that speak
//! different protocol versions (ADR-0009).
//!
//! Everything in this module is part of the frozen encoding. Its rules:
//!
//! - Never change, reorder or remove a variant or field of a type here, and
//!   never change what a type here contains (also not a type it uses from
//!   elsewhere, such as [`SoftwareVersion`]).
//! - Extend only by appending a variant to an enum, together with a new
//!   [`UpdateChannelVersion`]; a side sends that variant only to a peer whose
//!   update channel version is at least the new one.
//! - The encoding is pinned by golden bytes in `tests/update_channel.rs`.
//!
//! The freeze takes effect with the first release: until then nothing is in
//! the field, and version 1 may still change (ADR-0009).
//!
//! In a session whose Handshake matched, the same parts travel inside the
//! session's own messages ([`TrayMessage::Update`](crate::TrayMessage::Update)
//! and [`DeviceStatus::update`](crate::DeviceStatus::update)).

use crate::{ProtocolVersion, SoftwareVersion};
use serde::{Deserialize, Serialize};
use std::fmt;

/// The version of the update channel: which of its messages a side knows.
/// Each side states its own in the [`Handshake`](crate::Handshake); after a
/// protocol version mismatch both speak the lower of the two. Version 1 is App
/// and OS updates; a side at version 0 has no update channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct UpdateChannelVersion(pub u16);

/// The update channel version this build speaks. From the first release on,
/// raise it together with [`PROTOCOL_VERSION`](crate::PROTOCOL_VERSION)
/// whenever a variant is appended to a type in this module.
pub const UPDATE_CHANNEL_VERSION: UpdateChannelVersion = UpdateChannelVersion(1);

/// The first protocol version whose Handshake states the update channel
/// version (right after the protocol version). A peer at an older protocol
/// version has no update channel.
pub const FIRST_WITH_UPDATE_CHANNEL: ProtocolVersion = ProtocolVersion(11);

impl fmt::Display for UpdateChannelVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The most bytes of one [`UpdateChunk`].
pub const MAX_UPDATE_CHUNK: usize = 64 * 1024;

/// The most bytes of a [`PackageHead`].
pub const MAX_PACKAGE_HEAD: usize = 64 * 1024;

/// A message from the Tray app over the update channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrayUpdateMessage {
    /// The Tray app is still there ([`heartbeats`](crate::heartbeats)).
    Heartbeat,
    /// A part of a Device update.
    Update(UpdatePart),
}

/// A message from the Device daemon over the update channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(
    clippy::large_enum_variant,
    reason = "a few hundred bytes, sent only when the status changes; a Box would only add an allocation"
)]
pub enum DeviceUpdateMessage {
    /// The Device daemon is still there ([`heartbeats`](crate::heartbeats)).
    Heartbeat,
    /// What the Device daemon knows about Device updates: sent first, then on
    /// every change.
    Status(UpdateStatus),
}

/// One part of a Device update, from the Tray app: a Begin, the payload in
/// chunks, then the End. A Begin abandons a transfer under way, and so does
/// the end of the connection. There are no replies per part; the outcome
/// shows in the Device's status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdatePart {
    /// Begins an App update with the signed head of a Device app package.
    BeginApp(PackageHead),
    /// Begins an OS update with the signed head of a TinyThing OS package
    /// (its format is ticket 14's).
    BeginOs(PackageHead),
    /// The next piece of the payload, in order.
    Chunk(UpdateChunk),
    /// The payload is complete.
    End,
}

/// The signed head of a package: every byte of the package file before the
/// payload, exactly as it was signed. Opaque to the protocol, so the package
/// format can evolve without touching the update channel. At most
/// [`MAX_PACKAGE_HEAD`] bytes.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<u8>")]
pub struct PackageHead(Vec<u8>);

/// A [`PackageHead`] or an [`UpdateChunk`] longer than it may be.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("{what} of {length} bytes is longer than {max} bytes")]
pub struct TooLong {
    what: &'static str,
    length: usize,
    max: usize,
}

impl PackageHead {
    /// The head `bytes`; refused when longer than [`MAX_PACKAGE_HEAD`].
    pub fn new(bytes: Vec<u8>) -> Result<Self, TooLong> {
        bounded("a package head", bytes, MAX_PACKAGE_HEAD).map(Self)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}

impl TryFrom<Vec<u8>> for PackageHead {
    type Error = TooLong;

    fn try_from(bytes: Vec<u8>) -> Result<Self, TooLong> {
        Self::new(bytes)
    }
}

impl fmt::Debug for PackageHead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PackageHead({} bytes)", self.0.len())
    }
}

/// A piece of an update's payload, at most [`MAX_UPDATE_CHUNK`] bytes, so the
/// heartbeats go out between the pieces.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<u8>")]
pub struct UpdateChunk(Vec<u8>);

impl UpdateChunk {
    /// The piece `bytes`; refused when longer than [`MAX_UPDATE_CHUNK`].
    pub fn new(bytes: Vec<u8>) -> Result<Self, TooLong> {
        bounded("an update chunk", bytes, MAX_UPDATE_CHUNK).map(Self)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}

impl TryFrom<Vec<u8>> for UpdateChunk {
    type Error = TooLong;

    fn try_from(bytes: Vec<u8>) -> Result<Self, TooLong> {
        Self::new(bytes)
    }
}

impl fmt::Debug for UpdateChunk {
    /// The size, not the bytes: messages are logged in readable form.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "UpdateChunk({} bytes)", self.0.len())
    }
}

fn bounded(what: &'static str, bytes: Vec<u8>, max: usize) -> Result<Vec<u8>, TooLong> {
    if bytes.len() > max {
        return Err(TooLong {
            what,
            length: bytes.len(),
            max,
        });
    }
    Ok(bytes)
}

/// What the Device daemon reports about Device updates: over the update
/// channel, and as [`DeviceStatus::update`](crate::DeviceStatus::update) in a
/// session. A field is `None` while the Device daemon cannot tell.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UpdateStatus {
    /// The Device app the Device runs, or would run: the one installed by the
    /// last App update, else the one built into TinyThing OS.
    pub installed_app: Option<PackageIdentity>,
    /// Where the last App update has got to.
    pub app_update: AppUpdateState,
    /// The TinyThing OS the Device booted.
    pub os: Option<OsIdentity>,
    /// The Slot the Device booted from.
    pub slot: Option<Slot>,
    /// Where the last OS update has got to.
    pub os_update: OsUpdateState,
    /// How many Begins ([`UpdatePart::BeginApp`] and
    /// [`UpdatePart::BeginOs`], accepted or refused) the Device daemon has
    /// handled since it started, wrapping at `u32::MAX`. Counted before the
    /// status that answers a Begin goes out, so every answer to a Begin
    /// differs from the status before it, and a Tray app tells the answer
    /// to its own Begin from a status that was there before it (ADR-0009).
    pub begins: u32,
}

/// Which package a Device update is about, or which Device app a Device has:
/// its version and the hash of its payload. The hash decides whether two
/// packages differ (every dev build has the same version), so a failure names
/// the exact package and not every build of its version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PackageIdentity {
    pub version: SoftwareVersion,
    /// The SHA-256 of the payload: for a Device app the program itself, for
    /// TinyThing OS what its package's head states.
    pub sha256: Sha256Hash,
}

/// Which TinyThing OS a Device booted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct OsIdentity {
    pub version: SoftwareVersion,
    /// The SHA-256 of the payload of the OS package that wrote the booted
    /// Slot, as its head states it, kept by the Device daemon when it
    /// installed it; `None` for a Slot written by a Flash.
    pub sha256: Option<Sha256Hash>,
    /// Whether it is a dev or a release image, as its os-release states it
    /// (`VARIANT_ID`). A release Tray app updates only a release image's OS
    /// (ADR-0012).
    pub image: ImageKind,
}

/// Which kind of TinyThing OS image a Device runs. Travels as a one-byte
/// code, so a kind added by a newer Device daemon still reads, as
/// [`Unknown`](Self::Unknown).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "u8", into = "u8")]
pub enum ImageKind {
    /// The image does not say (its os-release has no `VARIANT_ID`): an image
    /// built before the kind was stated.
    NotStated,
    /// The release image: no way in, only release-signed updates.
    Release,
    /// The dev image: SSH, adbd, and dev-signed updates too.
    Dev,
    /// A code this side does not know, from a newer Device daemon.
    Unknown(u8),
}

impl From<u8> for ImageKind {
    fn from(code: u8) -> Self {
        match code {
            0 => Self::NotStated,
            1 => Self::Release,
            2 => Self::Dev,
            other => Self::Unknown(other),
        }
    }
}

impl From<ImageKind> for u8 {
    fn from(kind: ImageKind) -> Self {
        match kind {
            ImageKind::NotStated => 0,
            ImageKind::Release => 1,
            ImageKind::Dev => 2,
            ImageKind::Unknown(code) => code,
        }
    }
}

/// One of the two places on the Device that each hold a complete TinyThing OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Slot {
    A,
    B,
}

impl fmt::Display for Slot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::A => "A",
            Self::B => "B",
        })
    }
}

/// A SHA-256 hash; shown as 64 lower-case hex digits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Sha256Hash(pub [u8; 32]);

impl fmt::Display for Sha256Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for Sha256Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sha256Hash({self})")
    }
}

/// Where the last App update has got to. Kept by the Device daemon across
/// connections, so the outcome reaches a Tray app that connects later. Every
/// state about a particular package names it, so a Tray app can tell whether
/// it is about the package it bundles.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AppUpdateState {
    /// No App update under way; the last one, if any, succeeded.
    #[default]
    Idle,
    /// A package is arriving.
    Receiving,
    /// The new Device app `app` is installed and runs on trial: it is kept
    /// once it has proven healthy, else the previous one comes back.
    Trial { app: PackageIdentity },
    /// The last package was refused, and the Device app stayed as it was.
    /// `app` names the package once its head's signature was checked; `None`
    /// before that (the head could not be read or trusted) and for a part
    /// that came without a Begin.
    Refused {
        reason: RefusedReason,
        app: Option<PackageIdentity>,
    },
    /// The new Device app `app` failed its trial, and the previous one runs
    /// again. Not tried again automatically.
    RolledBack {
        app: PackageIdentity,
        reason: RollbackReason,
    },
}

/// Where the last OS update has got to. Kept by the Device daemon across
/// connections and reboots, so the outcome reaches a Tray app that connects
/// later, also from the Slot the Device fell back to. Every state about a
/// particular package names it, as in [`AppUpdateState`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OsUpdateState {
    /// No OS update under way, and no outcome to report.
    #[default]
    Idle,
    /// A package is arriving.
    Receiving,
    /// TinyThing OS `os` is written into the inactive Slot; the Device
    /// reboots into it.
    Installed { os: PackageIdentity },
    /// The Device booted TinyThing OS `os` and has not Confirmed it yet.
    Trial { os: PackageIdentity },
    /// TinyThing OS `os` is Confirmed.
    Confirmed { os: PackageIdentity },
    /// The last package was refused, and the Device stayed as it was. `os`
    /// names the package once its head's signature was checked, as in
    /// [`AppUpdateState::Refused`].
    Refused {
        reason: RefusedReason,
        os: Option<PackageIdentity>,
    },
    /// TinyThing OS `os` was never Confirmed, and the Device booted the
    /// previous Slot again. Not tried again automatically.
    FellBack {
        os: PackageIdentity,
        reason: FallbackReason,
    },
}

/// Why a package was refused. Travels as a one-byte code, so a code from a
/// newer Device daemon still reads, as [`Unknown`](Self::Unknown).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "u8", into = "u8")]
pub enum RefusedReason {
    /// Not a package head this Device daemon can read (layout or manifest
    /// format).
    Malformed,
    /// Signed with a key this Device does not trust (a dev package on a
    /// release image, say), or the Device trusts no key at all.
    UntrustedKey,
    /// The signature does not match the package.
    BadSignature,
    /// Built for another kind of Device.
    WrongTarget,
    /// The Device app speaks another local protocol than this Device daemon.
    LocalProtocol,
    /// Larger than the Device takes.
    TooLarge,
    /// The payload's length or hash differs from what the package states
    /// (cut short, say).
    Damaged,
    /// This Device app or TinyThing OS failed its trial before, so it is not
    /// tried again.
    FailedBefore,
    /// A Device update is on trial (a new Device app, or a TinyThing OS not
    /// yet Confirmed) or waits for its reboot; a Begin while a package is
    /// still arriving abandons that one instead.
    Busy,
    /// A chunk or an End without a Begin.
    OutOfOrder,
    /// The Device could not store it (no space left, say).
    Storage,
    /// This Device daemon cannot apply this kind of Device update (an OS
    /// update before ticket 14).
    Unsupported,
    /// A code this side does not know, from a newer Device daemon.
    Unknown(u8),
}

impl From<u8> for RefusedReason {
    fn from(code: u8) -> Self {
        match code {
            0 => Self::Malformed,
            1 => Self::UntrustedKey,
            2 => Self::BadSignature,
            3 => Self::WrongTarget,
            4 => Self::LocalProtocol,
            5 => Self::TooLarge,
            6 => Self::Damaged,
            7 => Self::FailedBefore,
            8 => Self::Busy,
            9 => Self::OutOfOrder,
            10 => Self::Storage,
            11 => Self::Unsupported,
            other => Self::Unknown(other),
        }
    }
}

impl From<RefusedReason> for u8 {
    fn from(reason: RefusedReason) -> Self {
        match reason {
            RefusedReason::Malformed => 0,
            RefusedReason::UntrustedKey => 1,
            RefusedReason::BadSignature => 2,
            RefusedReason::WrongTarget => 3,
            RefusedReason::LocalProtocol => 4,
            RefusedReason::TooLarge => 5,
            RefusedReason::Damaged => 6,
            RefusedReason::FailedBefore => 7,
            RefusedReason::Busy => 8,
            RefusedReason::OutOfOrder => 9,
            RefusedReason::Storage => 10,
            RefusedReason::Unsupported => 11,
            RefusedReason::Unknown(code) => code,
        }
    }
}

/// Why a new Device app was rolled back. Travels as a one-byte code, so a
/// code from a newer Device daemon still reads, as [`Unknown`](Self::Unknown).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "u8", into = "u8")]
pub enum RollbackReason {
    /// It stopped (crashed, or was stopped by the Watchdog) before it had
    /// proven healthy.
    Crashed,
    /// It had not proven healthy by the deadline (never connected, never drew
    /// its first frame).
    NeverHealthy,
    /// It reported another version than its package states.
    WrongVersion,
    /// Its trial was interrupted too often (the Device daemon restarted).
    Interrupted,
    /// A code this side does not know, from a newer Device daemon.
    Unknown(u8),
}

impl From<u8> for RollbackReason {
    fn from(code: u8) -> Self {
        match code {
            0 => Self::Crashed,
            1 => Self::NeverHealthy,
            2 => Self::WrongVersion,
            3 => Self::Interrupted,
            other => Self::Unknown(other),
        }
    }
}

impl From<RollbackReason> for u8 {
    fn from(reason: RollbackReason) -> Self {
        match reason {
            RollbackReason::Crashed => 0,
            RollbackReason::NeverHealthy => 1,
            RollbackReason::WrongVersion => 2,
            RollbackReason::Interrupted => 3,
            RollbackReason::Unknown(code) => code,
        }
    }
}

/// Why the Device fell back to the previous Slot. Travels as a one-byte code,
/// so a code from a newer Device daemon still reads, as
/// [`Unknown`](Self::Unknown).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "u8", into = "u8")]
pub enum FallbackReason {
    /// The new Slot booted three times without a Confirm (it did not boot,
    /// or the Device daemon never got that far).
    NeverConfirmed,
    /// The Device daemon on the new Slot gave it up: the Device app did not
    /// run and draw healthily.
    AppUnhealthy,
    /// The update was cut short before the Device could judge the new Slot:
    /// power was lost around the switch or the Confirm, or the boot
    /// environment was damaged or rewritten by a Flash, so the Device booted
    /// the Slot that environment names. The new TinyThing OS was not judged,
    /// so it is not counted as failed. Its code (2) is the one it had as
    /// `BootEnvReset`: the name changed, the wire and the history did not.
    Interrupted,
    /// A code this side does not know, from a newer Device daemon.
    Unknown(u8),
}

impl From<u8> for FallbackReason {
    fn from(code: u8) -> Self {
        match code {
            0 => Self::NeverConfirmed,
            1 => Self::AppUnhealthy,
            2 => Self::Interrupted,
            other => Self::Unknown(other),
        }
    }
}

impl From<FallbackReason> for u8 {
    fn from(reason: FallbackReason) -> Self {
        match reason {
            FallbackReason::NeverConfirmed => 0,
            FallbackReason::AppUnhealthy => 1,
            FallbackReason::Interrupted => 2,
            FallbackReason::Unknown(code) => code,
        }
    }
}
