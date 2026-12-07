//! The check of an incoming OS package (see the crate's docs).

use std::ops::Range;

use package_signing::{PayloadCheck, SignatureError, StreamCheck, StreamError};

use crate::{HARDWARE, OsManifest, SignedOsManifest, TrustedKeys};

/// Which image of the payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsPart {
    Boot,
    Root,
}

impl std::fmt::Display for OsPart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Boot => "boot",
            Self::Root => "root",
        })
    }
}

/// How big the Device's partitions for a Slot are: what each image of a
/// package must fit into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartitionSizes {
    pub boot: u64,
    pub root: u64,
}

impl PartitionSizes {
    /// The partitions of a Slot on the Car Thing as TinyThing OS lays them
    /// out: `boot_<slot>` 64 MiB, `root_<slot>` 516 MiB. A sender checks a
    /// package against these; a Device daemon passes the sizes it finds.
    pub const DEVICE: Self = Self {
        boot: 64 * 1024 * 1024,
        root: 516 * 1024 * 1024,
    };
}

/// A chunk of the payload split at the end of the boot image: the bytes
/// that go to the boot partition, then those that go to the root partition.
/// Either may be empty. As an iterator it gives the pieces that are not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pieces<'a> {
    pub boot: &'a [u8],
    pub root: &'a [u8],
}

impl<'a> IntoIterator for Pieces<'a> {
    type Item = (OsPart, &'a [u8]);
    type IntoIter = std::iter::Filter<
        std::array::IntoIter<(OsPart, &'a [u8]), 2>,
        fn(&(OsPart, &'a [u8])) -> bool,
    >;

    fn into_iter(self) -> Self::IntoIter {
        [(OsPart::Boot, self.boot), (OsPart::Root, self.root)]
            .into_iter()
            .filter(|(_, bytes)| !bytes.is_empty())
    }
}

/// Checks one incoming package: the head at Begin, then the payload as it
/// arrives, attributed to its images: the boot image as soon as it is whole,
/// the root image at End. Once it returns an error the package is refused;
/// there is no recovering a verifier.
#[derive(Debug)]
pub struct OsVerifier {
    manifest: OsManifest,
    boot_partition: u64,
    check: OsCheck,
}

impl OsVerifier {
    /// Checks the signed head of a package: its signature against `trusted`
    /// first, then its hardware, that neither image is empty, and that each
    /// image fits its partition in `sizes`. Nothing of the payload is needed
    /// yet, so a foreign or oversized package is refused before its first
    /// payload byte.
    pub fn begin(
        signed: &SignedOsManifest,
        trusted: &TrustedKeys,
        sizes: PartitionSizes,
    ) -> Result<Self, OsVerifyError> {
        let manifest = signed.verify(trusted)?.clone();
        Ok(Self {
            check: OsCheck::new(&manifest, sizes)?,
            boot_partition: sizes.boot,
            manifest,
        })
    }

    /// The manifest, signature checked; the payload is checked as it
    /// arrives and at [`OsVerifier::finish`].
    #[must_use]
    pub fn manifest(&self) -> &OsManifest {
        &self.manifest
    }

    /// The stretch of the boot partition after the boot image, in bytes
    /// from its start: the Device daemon fills it with zeros before it
    /// switches Slots, and its read-back finds only zeros there (the
    /// format's contract, see the crate's docs). Empty when the image fills
    /// the partition.
    #[must_use]
    pub fn boot_tail(&self) -> Range<u64> {
        // Begin made sure the image fits the partition.
        self.manifest.boot.len..self.boot_partition
    }

    /// The next part of the payload, split into the bytes for the boot
    /// partition and those for the root partition. A payload that runs past
    /// its announced length is refused here, as soon as it does, and so is a
    /// boot image with the wrong hash, as soon as it has arrived whole.
    pub fn update<'a>(&mut self, chunk: &'a [u8]) -> Result<Pieces<'a>, OsVerifyError> {
        self.check.receive(chunk)
    }

    /// The end of the payload: checks that both images are whole and the
    /// root image's hash, and hands back the manifest the payload now
    /// matches.
    pub fn finish(self) -> Result<OsManifest, OsVerifyError> {
        self.check.finish()?;
        Ok(self.manifest)
    }
}

/// The check of a payload against its manifest, shared by the Device (the
/// [`OsVerifier`], as the payload arrives) and the sender
/// (`OsPackage::check_payload`, before it sends): the manifest names the
/// hardware and two images that are not empty and fit their partitions; the
/// boot image has its length and hash as soon as it is whole, the root
/// image at the end, and the payload does not run past the root image.
#[derive(Debug)]
pub struct OsCheck {
    /// The boot image's check until it is whole, then none.
    boot: Option<StreamCheck>,
    root: StreamCheck,
}

impl OsCheck {
    pub(crate) fn new(manifest: &OsManifest, sizes: PartitionSizes) -> Result<Self, OsVerifyError> {
        if manifest.hardware != HARDWARE {
            return Err(OsVerifyError::WrongHardware {
                found: manifest.hardware.clone(),
            });
        }
        let images = [
            (OsPart::Boot, manifest.boot, sizes.boot),
            (OsPart::Root, manifest.root, sizes.root),
        ];
        for (part, image, _) in images {
            if image.len == 0 {
                return Err(OsVerifyError::EmptyPart { part });
            }
        }
        for (part, image, capacity) in images {
            if image.len > capacity {
                return Err(OsVerifyError::PartTooLarge {
                    part,
                    len: image.len,
                    capacity,
                });
            }
        }
        Ok(Self {
            boot: Some(StreamCheck::new(manifest.boot.len, manifest.boot.sha256)),
            root: StreamCheck::new(manifest.root.len, manifest.root.sha256),
        })
    }

    fn receive<'a>(&mut self, chunk: &'a [u8]) -> Result<Pieces<'a>, OsVerifyError> {
        // While the boot image is not whole, a chunk is the boot image's up
        // to the end of it.
        let boot_len = self.boot.as_ref().map_or(0, |boot| {
            usize::try_from(boot.remaining()).map_or(chunk.len(), |left| left.min(chunk.len()))
        });
        let (boot, root) = chunk.split_at(boot_len);
        if let Some(check) = &mut self.boot {
            check.update(boot).map_err(part_error(OsPart::Boot))?;
        }
        if let Some(whole) = self.boot.take_if(|check| check.remaining() == 0) {
            whole.finish().map_err(part_error(OsPart::Boot))?;
        }
        // Empty unless the boot image is whole.
        self.root.update(root).map_err(part_error(OsPart::Root))?;
        Ok(Pieces { boot, root })
    }
}

impl PayloadCheck for OsCheck {
    type Error = OsVerifyError;

    fn update(&mut self, chunk: &[u8]) -> Result<(), OsVerifyError> {
        self.receive(chunk).map(drop)
    }

    fn finish(self) -> Result<(), OsVerifyError> {
        if let Some(boot) = self.boot {
            boot.finish().map_err(part_error(OsPart::Boot))?;
        }
        self.root.finish().map_err(part_error(OsPart::Root))
    }
}

fn part_error(part: OsPart) -> impl Fn(StreamError) -> OsVerifyError {
    move |error| OsVerifyError::Stream { part, error }
}

/// Why an OS update package is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OsVerifyError {
    /// The head's signature is not accepted.
    #[error(transparent)]
    Signature(#[from] SignatureError),
    /// The package is for other hardware than the Device.
    #[error("the package is for {found:?}, not for {HARDWARE:?}")]
    WrongHardware { found: String },
    /// An image of nothing: no OS boots from it.
    #[error("the package's {part} image is empty")]
    EmptyPart { part: OsPart },
    /// An image longer than the partition it is written to.
    #[error("the {part} image is {len} bytes, its partition holds {capacity}")]
    PartTooLarge {
        part: OsPart,
        len: u64,
        capacity: u64,
    },
    /// An image ended early (at End), ran past its length (the root image,
    /// as it arrived) or has another hash. The part tells the Device daemon
    /// which partition holds bytes it must not use.
    #[error("the {part} image has {error}")]
    Stream {
        part: OsPart,
        #[source]
        error: StreamError,
    },
}
