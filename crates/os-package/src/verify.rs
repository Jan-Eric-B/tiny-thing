//! The check of an incoming OS package (see the crate's docs).

use package_signing::{SignatureError, StreamCheck, StreamError};

use crate::{HARDWARE, OsManifest, Part, SignedOsManifest, TrustedKeys};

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

/// Checks one incoming package: the head at Begin, each part as it has
/// arrived whole, the length and hash of the whole payload at End. Once it
/// returns an error the package is refused; there is no recovering a
/// verifier.
#[derive(Debug)]
pub struct OsVerifier {
    manifest: OsManifest,
    check: PayloadCheck,
}

impl OsVerifier {
    /// Checks the signed head of a package: its signature against `trusted`
    /// first, then its hardware, that it agrees with itself, and that each
    /// image fits its partition in `sizes`. Nothing of the payload is needed
    /// yet, so a foreign or oversized package is refused before its first
    /// payload byte.
    pub fn begin(
        signed: &SignedOsManifest,
        trusted: &TrustedKeys,
        sizes: PartitionSizes,
    ) -> Result<Self, OsVerifyError> {
        signed.head.verify(trusted)?;
        let manifest = signed.manifest.clone();
        let check = PayloadCheck::new(manifest.clone())?;
        for (part, image, capacity) in [
            (OsPart::Boot, manifest.boot, sizes.boot),
            (OsPart::Root, manifest.root, sizes.root),
        ] {
            if image.len > capacity {
                return Err(OsVerifyError::PartTooLarge {
                    part,
                    len: image.len,
                    capacity,
                });
            }
        }
        Ok(Self { manifest, check })
    }

    /// The manifest, signature checked; the payload is checked as it
    /// arrives and at [`OsVerifier::finish`].
    #[must_use]
    pub fn manifest(&self) -> &OsManifest {
        &self.manifest
    }

    /// The next part of the payload. A payload that runs past its announced
    /// length is refused here, as soon as it does, and so is a boot or root
    /// image with the wrong hash, as soon as it has arrived whole.
    pub fn update(&mut self, chunk: &[u8]) -> Result<(), OsVerifyError> {
        self.check.update(chunk)
    }

    /// The end of the payload: checks its length and hash, and hands back the
    /// manifest it now matches.
    pub fn finish(self) -> Result<OsManifest, OsVerifyError> {
        self.check.finish()?;
        Ok(self.manifest)
    }
}

/// Whether `payload` is what `manifest` states, the check the Device makes
/// of the payload and the sender repeats before it sends.
pub(crate) fn check_payload(manifest: &OsManifest, payload: &[u8]) -> Result<(), OsVerifyError> {
    let mut check = PayloadCheck::new(manifest.clone())?;
    check.update(payload)?;
    check.finish()
}

/// The check of a payload against its manifest: the manifest names the
/// hardware and agrees with itself, the payload does not run past its length,
/// the boot image and then the root image have their length and hash as soon
/// as they are whole, and at the end the payload has its length and hash.
#[derive(Debug)]
struct PayloadCheck {
    /// The whole payload.
    payload: StreamCheck,
    /// The image being received; none once both are whole.
    boot: Option<StreamCheck>,
    root: Option<StreamCheck>,
}

impl PayloadCheck {
    fn new(manifest: OsManifest) -> Result<Self, OsVerifyError> {
        if manifest.hardware != HARDWARE {
            return Err(OsVerifyError::WrongHardware {
                found: manifest.hardware,
            });
        }
        let Part { len: boot, .. } = manifest.boot;
        let Part { len: root, .. } = manifest.root;
        if boot == 0 || root == 0 || boot.checked_add(root) != Some(manifest.payload_len) {
            return Err(OsVerifyError::InconsistentManifest);
        }
        Ok(Self {
            payload: StreamCheck::new(manifest.payload_len, manifest.payload_sha256),
            boot: Some(StreamCheck::new(boot, manifest.boot.sha256)),
            root: Some(StreamCheck::new(root, manifest.root.sha256)),
        })
    }

    fn update(&mut self, chunk: &[u8]) -> Result<(), OsVerifyError> {
        self.payload.update(chunk)?;
        let mut rest = chunk;
        if let Some(boot) = &mut self.boot {
            let (own, after) = rest.split_at(rest.len().min(to_usize(boot.remaining())));
            boot.update(own)?;
            rest = after;
            if boot.remaining() == 0 {
                finish_part(self.boot.take(), OsPart::Boot)?;
            }
        }
        // The boot image is whole, or the chunk ended inside it.
        if self.boot.is_none()
            && let Some(root) = &mut self.root
        {
            root.update(rest)?;
            if root.remaining() == 0 {
                finish_part(self.root.take(), OsPart::Root)?;
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<(), OsVerifyError> {
        Ok(self.payload.finish()?)
    }
}

/// `usize` of a length that is at most the size of a chunk.
fn to_usize(len: u64) -> usize {
    usize::try_from(len).unwrap_or(usize::MAX)
}

fn finish_part(check: Option<StreamCheck>, part: OsPart) -> Result<(), OsVerifyError> {
    check
        .map_or(Ok(()), StreamCheck::finish)
        .map_err(|error| match error {
            StreamError::HashMismatch => OsVerifyError::PartHashMismatch { part },
            // A part is finished only when it has its length.
            StreamError::Length { expected, received } => {
                OsVerifyError::Length { expected, received }
            }
        })
}

/// Why an OS update package is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OsVerifyError {
    /// The Device trusts no update key at all, so it takes no update.
    #[error("this Device trusts no update key")]
    NoTrustedKeys,
    /// Signed by a key this Device does not trust.
    #[error("the package is signed with a key this Device does not trust")]
    UntrustedKey,
    /// The signature does not match the manifest.
    #[error("the package signature does not match its manifest")]
    BadSignature,
    /// The package is for other hardware than the Device.
    #[error("the package is for {found:?}, not for {HARDWARE:?}")]
    WrongHardware { found: String },
    /// An image of nothing, or lengths that do not add up to the payload.
    #[error("the package manifest does not agree with itself")]
    InconsistentManifest,
    /// An image longer than the partition it is written to.
    #[error("the {part} image is {len} bytes, its partition holds {capacity}")]
    PartTooLarge {
        part: OsPart,
        len: u64,
        capacity: u64,
    },
    /// The payload ended early (at End) or ran past its length (as it
    /// arrived).
    #[error("the payload is {received} bytes, the manifest says {expected}")]
    Length { expected: u64, received: u64 },
    /// The boot or root image does not match its hash in the manifest.
    #[error("the {part} image does not match the hash in the manifest")]
    PartHashMismatch { part: OsPart },
    /// Each image matches its hash, the payload as a whole does not.
    #[error("the payload does not match the hash in the manifest")]
    HashMismatch,
}

impl From<SignatureError> for OsVerifyError {
    fn from(error: SignatureError) -> Self {
        match error {
            SignatureError::NoTrustedKeys => Self::NoTrustedKeys,
            SignatureError::UntrustedKey => Self::UntrustedKey,
            SignatureError::BadSignature => Self::BadSignature,
        }
    }
}

impl From<StreamError> for OsVerifyError {
    fn from(error: StreamError) -> Self {
        match error {
            StreamError::Length { expected, received } => Self::Length { expected, received },
            StreamError::HashMismatch => Self::HashMismatch,
        }
    }
}
