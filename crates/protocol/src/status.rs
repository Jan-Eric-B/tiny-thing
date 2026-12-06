use crate::{SoftwareVersion, UpdateStatus};
use serde::{Deserialize, Serialize};

/// What the Device daemon reports about the Device, beyond its own version
/// (which the Handshake carries). The Device app reports its version when it
/// starts, so it is `None` until then.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DeviceStatus {
    /// The version of the Device app that runs, once it has reported it.
    pub app_version: Option<SoftwareVersion>,
    /// The installed Device app and TinyThing OS and the state of their
    /// updates: the status the update channel carries, so deciding about a
    /// Device update works the same in a session and over the update channel.
    pub update: UpdateStatus,
}
