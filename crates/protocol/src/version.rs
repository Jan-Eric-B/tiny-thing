use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// The version of the wire format. Both sides must speak the same one.
///
/// Bump it on every change to a message's encoding, including added fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ProtocolVersion(pub u16);

/// The protocol version this build speaks.
///
/// 2: Now Playing carries the playback state; the Device sends input actions.
/// 3: the Tray app sends the Volume; the Device sends Volume steps.
/// 4: Now Playing carries an Artwork id; the Device asks for Artwork it does
///    not have, and the Tray app sends it.
/// 5: the Tray app says when it cannot make the Artwork asked for; Artwork
///    is checked against the screen and Artwork box sizes when it is read.
/// 6: Now Playing carries the position, duration, playback rate and whether
///    it can seek; the Device sends seeks.
/// 7: both sides send heartbeats.
/// 8: the Tray app sends the computer's Clock.
/// 9: the Tray app sends the settings that affect the Device; the Device
///    daemon sends the Device status.
/// 10: the Tray app asks for the Device's logs and the Device daemon sends
///    them in parts; the Device app sends its log lines to the Device daemon.
/// 11: the Handshake states the update channel version, and after a protocol
///    version mismatch both sides go on with the update channel (ADR-0009);
///    the Tray app sends App and OS updates; the Device status carries the
///    installed Device app and TinyThing OS, the booted Slot and the state of
///    both updates; the Device app says when it has drawn its first frame.
/// 12: every App and OS update state about a particular package names it by
///    version and payload hash (a refusal once the head's signature is
///    checked); the update status counts the Begins the Device daemon has
///    handled, so a Tray app tells the answer to its Begin from an older
///    status.
/// 13: the update status's TinyThing OS states whether it is a dev or a
///    release image (ADR-0012).
pub const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion(13);

impl fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A TinyThing release version, `major.minor.patch` as in Semantic Versioning.
/// A pre-release or build suffix is not part of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SoftwareVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl SoftwareVersion {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Builds a version from its three decimal parts as text, so that a crate
    /// can turn its package version into a constant:
    ///
    /// ```
    /// # use protocol::SoftwareVersion;
    /// const VERSION: SoftwareVersion = SoftwareVersion::from_parts(
    ///     env!("CARGO_PKG_VERSION_MAJOR"),
    ///     env!("CARGO_PKG_VERSION_MINOR"),
    ///     env!("CARGO_PKG_VERSION_PATCH"),
    /// );
    /// ```
    ///
    /// # Panics
    ///
    /// Panics if a part is not a decimal `u32`. Used in a `const` item, that
    /// panic is a compile error.
    pub const fn from_parts(major: &str, minor: &str, patch: &str) -> Self {
        Self::new(part(major), part(minor), part(patch))
    }
}

const fn part(text: &str) -> u32 {
    match u32::from_str_radix(text, 10) {
        Ok(value) => value,
        Err(_) => panic!("a version part must be a decimal u32"),
    }
}

impl fmt::Display for SoftwareVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Text that is not a [`SoftwareVersion`]: anything but three decimal parts
/// separated by dots.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not a version of the form major.minor.patch")]
pub struct NotASoftwareVersion(String);

impl FromStr for SoftwareVersion {
    type Err = NotASoftwareVersion;

    /// Reads `major.minor.patch`, each part decimal digits only (no sign, no
    /// spaces, no pre-release or build suffix).
    fn from_str(text: &str) -> Result<Self, NotASoftwareVersion> {
        let refused = || NotASoftwareVersion(text.to_owned());
        let decimal = |part: &str| {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            part.parse::<u32>().ok()
        };
        let mut parts = text.split('.').map(decimal);
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(Some(major)), Some(Some(minor)), Some(Some(patch)), None) => {
                Ok(Self::new(major, minor, patch))
            }
            _ => Err(refused()),
        }
    }
}
