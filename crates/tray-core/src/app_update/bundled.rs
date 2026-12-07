//! The Device app package bundled in the Tray app, checked and ready to
//! send.

use crate::delivery::{PayloadSource, Transfer};
use app_package::{MAX_PAYLOAD_LEN, Package, PackageError, VerifyError};
use protocol::{PackageHead, PackageIdentity, TooLong, UpdatePart};
use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;

/// The Device app package bundled in the Tray app, ready to send. Clones
/// share the package.
#[derive(Debug, Clone)]
pub struct BundledApp {
    pub(super) package: Arc<Package>,
    pub(super) head: PackageHead,
}

/// How far past the largest payload a package file is read: room for its head
/// (at most about 4.2 KiB).
const READ_MARGIN: u64 = 64 * 1024;

/// A Device app package the Tray app cannot send.
#[derive(Debug, thiserror::Error)]
pub enum BundledAppError {
    #[error("cannot read the Device app package: {0}")]
    Read(#[from] PackageError),
    #[error("the Device app package's head is too long to send: {0}")]
    HeadTooLong(#[from] TooLong),
    /// The payload is not what the manifest states (a cut-short or altered
    /// file), or too large for a Device: it would be refused, so it is not
    /// bundled.
    #[error("the Device app package is damaged: {0}")]
    Damaged(#[from] VerifyError),
}

impl BundledApp {
    /// `package`, ready to send.
    pub fn new(package: Package) -> Result<Self, BundledAppError> {
        package.check_payload()?;
        let head = PackageHead::new(package.signed_manifest().to_bytes())?;
        Ok(Self {
            package: Arc::new(package),
            head,
        })
    }

    /// The package in the file at `path`.
    pub fn read(path: &Path) -> Result<Self, BundledAppError> {
        let file = std::fs::File::open(path).map_err(PackageError::from)?;
        // A file larger than a package can be is not read to its end: the
        // payload that fills the margin is too large for `new` to accept.
        let limited = std::io::BufReader::new(file).take(MAX_PAYLOAD_LEN + READ_MARGIN);
        Self::new(Package::read_from(limited)?)
    }

    /// Which Device app it carries, as its manifest states.
    pub fn identity(&self) -> PackageIdentity {
        let manifest = self.package.manifest();
        PackageIdentity {
            version: manifest.version,
            sha256: manifest.payload_sha256,
        }
    }

    /// Sending it: `BeginApp`, then the payload from memory.
    pub(crate) fn transfer(&self) -> Transfer {
        Transfer::new(
            UpdatePart::BeginApp(self.head.clone()),
            Box::new(InMemory(Arc::clone(&self.package))),
        )
    }
}

/// The payload of a Device app package, held in memory (about 13 MB).
#[derive(Debug)]
struct InMemory(Arc<Package>);

impl PayloadSource for InMemory {
    fn len(&self) -> u64 {
        self.0.payload().len() as u64
    }

    fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> io::Result<()> {
        let payload = self.0.payload();
        let start = usize::try_from(offset).map_err(io::Error::other)?;
        let piece = start
            .checked_add(buffer.len())
            .and_then(|end| payload.get(start..end))
            .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
        buffer.copy_from_slice(piece);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_update::fixtures::package;

    /// The package file of `package(payload_len)` as bytes, for a test to
    /// damage.
    fn file_of(payload_len: usize) -> Vec<u8> {
        let mut file = Vec::new();
        package(payload_len).write_to(&mut file).unwrap();
        file
    }

    fn bundling(file: &[u8]) -> Result<BundledApp, BundledAppError> {
        BundledApp::new(Package::read_from(file).unwrap())
    }

    #[test]
    fn an_intact_package_file_can_be_bundled() {
        assert!(bundling(&file_of(5000)).is_ok());
    }

    #[test]
    fn a_package_whose_payload_is_cut_short_cannot_be_bundled() {
        let mut file = file_of(5000);
        file.truncate(file.len() - 10);
        assert!(matches!(bundling(&file), Err(BundledAppError::Damaged(_))));
    }

    #[test]
    fn a_package_with_bytes_after_its_payload_cannot_be_bundled() {
        let mut file = file_of(5000);
        file.extend_from_slice(b"trailing");
        assert!(matches!(bundling(&file), Err(BundledAppError::Damaged(_))));
    }

    #[test]
    fn a_package_whose_payload_has_another_hash_cannot_be_bundled() {
        let mut file = file_of(5000);
        let last = file.len() - 1;
        file[last] ^= 1;
        assert!(matches!(bundling(&file), Err(BundledAppError::Damaged(_))));
    }

    #[test]
    fn a_package_larger_than_a_device_takes_cannot_be_bundled() {
        let file = file_of(usize::try_from(app_package::MAX_PAYLOAD_LEN).unwrap() + 1);
        assert!(matches!(bundling(&file), Err(BundledAppError::Damaged(_))));
    }
}
