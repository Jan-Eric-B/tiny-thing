//! What the Tray core knows about the Device it is connected to.

use protocol::{DeviceStatus, Handshake, SoftwareVersion};

/// What the Tray core knows about the Device it has a session with: the
/// Device daemon's version from the Handshake, and the rest as the Device
/// daemon reports it ([`DeviceStatus`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// The version of the Device daemon.
    pub daemon_version: SoftwareVersion,
    /// What the Device daemon reports; a field is `None` until it is known
    /// (the Device app's version may come later than the Handshake, the OS
    /// version and Slot are unknown until tickets 11 to 14).
    pub status: DeviceStatus,
}

impl DeviceInfo {
    /// What the Handshake tells: only the Device daemon's version.
    pub(crate) fn from_handshake(device: &Handshake) -> Self {
        Self {
            daemon_version: device.software_version,
            status: DeviceStatus::default(),
        }
    }
}
