//! What the tests of this module share.

use app_package::{AppInfo, Package, SigningKey};
use protocol::{PackageIdentity, Sha256Hash, SoftwareVersion, UpdateStatus};

pub(crate) const OLD: SoftwareVersion = SoftwareVersion::new(0, 1, 0);
pub(crate) const NEW: SoftwareVersion = SoftwareVersion::new(0, 2, 0);

/// The Device app `version` whose hash is all `hash` bytes.
pub(crate) fn app(version: SoftwareVersion, hash: u8) -> PackageIdentity {
    PackageIdentity {
        version,
        sha256: Sha256Hash([hash; 32]),
    }
}

pub(crate) fn bundled(version: SoftwareVersion, hash: u8) -> PackageIdentity {
    app(version, hash)
}

pub(crate) fn running(version: SoftwareVersion, hash: u8) -> UpdateStatus {
    UpdateStatus {
        installed_app: Some(app(version, hash)),
        ..UpdateStatus::default()
    }
}

/// A package of the Device app [`NEW`] with a payload of `payload_len` bytes.
pub(crate) fn package(payload_len: usize) -> Package {
    let payload = (0..payload_len).map(|i| (i % 251) as u8).collect();
    let info = AppInfo {
        version: NEW,
        target: "aarch64-unknown-linux-musl".to_owned(),
        local_protocol: protocol::local::LOCAL_PROTOCOL_VERSION,
    };
    app_package::build(payload, info, &SigningKey::from_bytes(&[7; 32]))
}
