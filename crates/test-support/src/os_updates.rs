//! OS updates for the Device daemon of
//! [`start_device_daemon_with_os_updates`](crate::start_device_daemon_with_os_updates):
//! a [`FakeBoot`] for its Slots and boot environment, and a [`FakeRebooter`]
//! that only counts.
//!
//! ```ignore
//! let daemon = start_device_daemon_with_os_updates(FakeBoot::flashed()).await;
//! let package = daemon.os_package(SoftwareVersion::new(0, 2, 0), &boot_image, &root_image);
//! // Send `package` with a BeginOs; once it is Installed:
//! assert_eq!(daemon.rebooter().reboots(), 1);
//! daemon.boot().reboot(); // U-Boot picks the new Slot
//! ```

use crate::{AppUpdateDaemon, FakeBoot};
use device_daemon::{HistoryFolder, OsUpdateConfig, Rebooter};
use os_package::{OsPackage, SigningKey, TrustedKeys};
use protocol::SoftwareVersion;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A rebooter that reboots nothing: it counts the reboots asked for, and a
/// test reboots the [`FakeBoot`] itself when it wants to.
#[derive(Debug, Default)]
pub struct FakeRebooter {
    reboots: AtomicUsize,
}

impl FakeRebooter {
    /// How many reboots the Device daemon asked for.
    pub fn reboots(&self) -> usize {
        self.reboots.load(Ordering::SeqCst)
    }
}

impl Rebooter for FakeRebooter {
    fn reboot(&self) -> std::io::Result<()> {
        self.reboots.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// What a Device daemon with OS updates has besides App updates.
#[derive(Debug)]
pub(crate) struct OsParts {
    pub(crate) history_folder: PathBuf,
    pub(crate) boot: FakeBoot,
    pub(crate) rebooter: Arc<FakeRebooter>,
}

impl OsParts {
    pub(crate) fn config(&self, key: &SigningKey) -> OsUpdateConfig {
        OsUpdateConfig {
            slots: self.boot.slot_devices(),
            boot_env: Arc::new(self.boot.clone()),
            history: Arc::new(HistoryFolder::new(&self.history_folder)),
            trusted_keys: TrustedKeys::from_keys([key.verifying_key()]),
            rebooter: self.rebooter.clone(),
            os_release: self.boot.os_release_path(),
        }
    }
}

impl AppUpdateDaemon {
    fn os(&self) -> &OsParts {
        self.os
            .as_ref()
            .expect("a Device daemon started with OS updates")
    }

    /// The Device's boot: its boot environment and Slots.
    pub fn boot(&self) -> &FakeBoot {
        &self.os().boot
    }

    pub fn rebooter(&self) -> &FakeRebooter {
        &self.os().rebooter
    }

    /// The folder of the OS update history.
    pub fn os_history_folder(&self) -> &Path {
        &self.os().history_folder
    }

    /// An OS package of the images `boot` and `root` at `version` the Device
    /// daemon accepts: signed with the trusted key, for the Device's
    /// hardware. The boot image is trimmed as the packer trims it.
    pub fn os_package(&self, version: SoftwareVersion, boot: &[u8], root: &[u8]) -> OsPackage {
        os_package::build(version, boot, root, self.signing_key()).unwrap()
    }
}
