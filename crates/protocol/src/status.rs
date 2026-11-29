use crate::SoftwareVersion;
use serde::{Deserialize, Serialize};
use std::fmt;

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

/// What the Device daemon reports about the Device, beyond its own version
/// (which the Handshake carries). A field is `None` until it is known: the
/// Device app reports its version when it starts, and the TinyThing OS version
/// and the active Slot follow with the OS (tickets 11 to 14).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DeviceStatus {
    /// The version of the Device app, once one has reported it.
    pub app_version: Option<SoftwareVersion>,
    /// The version of the TinyThing OS.
    pub os: Option<SoftwareVersion>,
    /// The Slot the Device booted from.
    pub slot: Option<Slot>,
}
