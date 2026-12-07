//! The TinyThing OS package the Tray app offers, checked and ready to send.
//! About 77 MB: its payload stays in the file, read a chunk at a time.

use super::decision::OsOrigin;
use crate::delivery::{PayloadSource, Transfer};
use os_package::{
    MAX_PAYLOAD_LEN, OsManifest, OsVerifyError, PackageError, PayloadReadError, SignedOsManifest,
};
use protocol::{PackageHead, PackageIdentity, TooLong, UpdatePart};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The TinyThing OS package the Tray app offers, ready to send: its head in
/// memory, its payload in the file it was checked in. Clones share the head.
#[derive(Debug, Clone)]
pub struct BundledOs {
    path: Arc<Path>,
    head: PackageHead,
    manifest: Arc<OsManifest>,
    /// Where the payload starts in the file.
    payload_start: u64,
    origin: OsOrigin,
}

/// An OS package the Tray app cannot send.
#[derive(Debug, thiserror::Error)]
pub enum BundledOsError {
    /// The file cannot be read, or its head is not an OS package's.
    #[error("cannot read the TinyThing OS package: {0}")]
    Read(#[from] PackageError),
    #[error("the TinyThing OS package's head is too long to send: {0}")]
    HeadTooLong(#[from] TooLong),
    /// The payload is not what the manifest states (a cut-short or altered
    /// file), or the package does not fit a Device: it would be refused, so
    /// it is not offered.
    #[error("the TinyThing OS package is damaged: {0}")]
    Damaged(#[from] OsVerifyError),
}

impl BundledOs {
    /// The package in the file at `path`, which came to the Tray app as
    /// `origin` says. Reads the head and checks the payload against it,
    /// streaming it from the file (never more than [`MAX_PAYLOAD_LEN`] past
    /// the head), so the payload is never in memory whole. Says nothing about
    /// the signature: the Device checks it with the keys it trusts.
    pub fn read(path: &Path, origin: OsOrigin) -> Result<Self, BundledOsError> {
        let mut reader = BufReader::new(File::open(path).map_err(PackageError::from)?);
        let signed = SignedOsManifest::read_from(&mut reader)?;
        let bytes = signed.to_bytes();
        let payload_start = bytes.len() as u64;
        let head = PackageHead::new(bytes)?;
        // A file larger than a package can be is not read to its end: the
        // check refuses a payload that runs past its manifest's length as
        // soon as it does, and this caps it for one that states a huge one.
        signed
            .check_payload_from(reader.take(MAX_PAYLOAD_LEN + 1))
            .map_err(|error| match error {
                PayloadReadError::Payload(error) => BundledOsError::Damaged(error),
                PayloadReadError::Io(error) => BundledOsError::Read(error.into()),
            })?;
        Ok(Self {
            path: path.into(),
            head,
            manifest: Arc::new(signed.manifest().clone()),
            payload_start,
            origin,
        })
    }

    /// Which TinyThing OS it carries: its version, and the identity hash a
    /// Device reports for it ([`OsManifest::identity_sha256`]).
    pub fn identity(&self) -> PackageIdentity {
        PackageIdentity {
            version: self.manifest.version,
            sha256: self.manifest.identity_sha256(),
        }
    }

    /// How the Tray app came by it.
    pub fn origin(&self) -> OsOrigin {
        self.origin
    }

    /// The file it is read from.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Sending it: `BeginOs`, then the payload read from the file.
    pub(crate) fn transfer(&self) -> Transfer {
        Transfer::new(
            UpdatePart::BeginOs(self.head.clone()),
            Box::new(FromFile {
                path: self.path.to_path_buf(),
                start: self.payload_start,
                len: self.manifest.payload_len(),
                file: None,
            }),
        )
    }
}

/// The payload of an OS package, read from its file as it is sent. The file
/// opens with the first chunk and stays open until the transfer ends.
#[derive(Debug)]
struct FromFile {
    path: PathBuf,
    start: u64,
    len: u64,
    /// The open file and where it reads next.
    file: Option<(File, u64)>,
}

impl PayloadSource for FromFile {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> io::Result<()> {
        let (file, at) = match &mut self.file {
            Some(open) => open,
            None => self.file.insert((File::open(&self.path)?, u64::MAX)),
        };
        let wanted = self.start + offset;
        if *at != wanted {
            file.seek(SeekFrom::Start(wanted))?;
        }
        // An error leaves the position unknown: seek again next time.
        *at = u64::MAX;
        file.read_exact(buffer)?;
        *at = wanted + buffer.len() as u64;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delivery::Delivery;
    use os_package::SigningKey;
    use protocol::SoftwareVersion;
    use test_support::TempFolder as Folder;

    /// The bytes of a package file with a boot image of `boot` bytes and a
    /// root image of `root` bytes.
    fn package_file(boot: usize, root: usize) -> (Vec<u8>, Vec<u8>) {
        let boot: Vec<u8> = (0..boot).map(|i| (i % 249) as u8 + 1).collect();
        let root: Vec<u8> = (0..root).map(|i| (i % 241) as u8).collect();
        let package = os_package::build(
            SoftwareVersion::new(0, 2, 0),
            &boot,
            &root,
            &SigningKey::from_bytes(&[7; 32]),
        )
        .unwrap();
        let mut file = Vec::new();
        package.write_to(&mut file).unwrap();
        (file, package.payload().to_vec())
    }

    fn reading(folder: &Folder, file: &[u8]) -> Result<BundledOs, BundledOsError> {
        let path = folder.path().join("tinything-os.ttos");
        std::fs::write(&path, file).unwrap();
        BundledOs::read(&path, OsOrigin::Bundled)
    }

    #[test]
    fn an_intact_package_is_sent_from_its_file_in_chunks() {
        let folder = Folder::new("intact");
        let (file, payload) = package_file(8192, 150 * 1024);
        let bundled = reading(&folder, &file).unwrap();
        let mut delivery = Delivery::NotYet;
        delivery.start(bundled.transfer(), 0);

        let parts: Vec<UpdatePart> = std::iter::from_fn(|| delivery.next_part()).collect();

        assert!(matches!(parts.first(), Some(UpdatePart::BeginOs(_))));
        assert_eq!(parts.last(), Some(&UpdatePart::End));
        let chunks: Vec<&[u8]> = parts[1..parts.len() - 1]
            .iter()
            .map(|part| match part {
                UpdatePart::Chunk(chunk) => chunk.as_bytes(),
                other => panic!("expected a chunk, got {other:?}"),
            })
            .collect();
        assert!(chunks.iter().all(|chunk| chunk.len() <= 64 * 1024));
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks.concat(), payload);
    }

    #[test]
    fn its_identity_is_the_manifests() {
        let folder = Folder::new("identity");
        let (file, _) = package_file(4096, 4096);
        let bundled = reading(&folder, &file).unwrap();
        let manifest = SignedOsManifest::read_from(&mut file.as_slice()).unwrap();
        assert_eq!(
            bundled.identity(),
            PackageIdentity {
                version: SoftwareVersion::new(0, 2, 0),
                sha256: manifest.manifest().identity_sha256(),
            }
        );
    }

    #[test]
    fn a_package_cut_short_or_with_trailing_bytes_or_altered_is_damaged() {
        let folder = Folder::new("damaged");
        let (file, _) = package_file(4096, 10_000);
        let mut short = file.clone();
        short.truncate(file.len() - 10);
        let mut long = file.clone();
        long.extend_from_slice(b"trailing");
        let mut altered = file.clone();
        let last = altered.len() - 1;
        altered[last] ^= 1;
        for damaged in [short, long, altered] {
            assert!(matches!(
                reading(&folder, &damaged),
                Err(BundledOsError::Damaged(_))
            ));
        }
    }

    #[test]
    fn an_app_package_is_not_an_os_package() {
        let folder = Folder::new("app");
        let package = app_package::build(
            vec![1; 100],
            app_package::AppInfo {
                version: SoftwareVersion::new(0, 2, 0),
                target: "aarch64-unknown-linux-musl".to_owned(),
                local_protocol: protocol::local::LOCAL_PROTOCOL_VERSION,
            },
            &SigningKey::from_bytes(&[7; 32]),
        );
        let mut file = Vec::new();
        package.write_to(&mut file).unwrap();
        assert!(matches!(
            reading(&folder, &file),
            Err(BundledOsError::Read(_))
        ));
    }

    #[test]
    fn a_missing_file_cannot_be_read() {
        let folder = Folder::new("missing");
        assert!(matches!(
            BundledOs::read(&folder.path().join("absent.ttos"), OsOrigin::Bundled),
            Err(BundledOsError::Read(PackageError::Io(_)))
        ));
    }
}
