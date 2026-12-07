//! The OS package of an OS update: one file that carries a new TinyThing OS
//! (the boot partition and the root partition of one Slot) and a signature
//! over what it claims to be.
//!
//! It is laid out like the App package (`app-package`, with the head, the
//! package file and the signature shared through `package-signing`), all
//! integers little-endian:
//!
//! | Bytes | Content |
//! | --- | --- |
//! | 7 | [`MAGIC`], `TTOS\0\0\x01`; the last byte is the [`LAYOUT_VERSION`] |
//! | 4 | length of the manifest, at most [`MAX_MANIFEST_LEN`] |
//! | n | the [`OsManifest`], postcard |
//! | 32 | the Ed25519 public key that signed it |
//! | 64 | the Ed25519 signature over [`MAGIC`] followed by the manifest bytes |
//! | `boot.len` | the boot image: the boot partition's FAT image, trimmed |
//! | `root.len` | the root image: the root partition's squashfs |
//!
//! Everything before the payload is the head, a [`SignedOsManifest`]: the Tray
//! app sends it at Begin, and the Device daemon checks its signature, its
//! hardware and the sizes of its images against its partitions before any
//! payload byte arrives ([`OsVerifier::begin`]). The manifest records the
//! length and SHA-256 of each image, so the signature covers every byte; the
//! [`OsVerifier`] tells the Device daemon which image each byte belongs to,
//! and checks the boot image as soon as it has arrived whole, so a damaged
//! boot image is found before the root image is written.
//!
//! The OS a package carries is known by [`OsManifest::identity_sha256`], the
//! SHA-256 of the boot image's hash followed by the root image's: the hash a
//! Device reports for it (`PackageIdentity.sha256`), refuses again after a
//! failed trial (FailedBefore) and records for a Slot in its boot
//! environment (`tt_os_<slot>`).
//!
//! The boot image is trimmed by the packer ([`trim_boot_image`]): the FAT
//! image of a 64 MiB partition is mostly zeros, and everything after its last
//! non-zero 4 KiB block is not sent. Those zeros are not all free space: a
//! file whose last clusters hold only zeros (a black `logo.bmp`, say) ends
//! in them. So the boot partition of an updated Slot must hold the boot image
//! and then zeros to its end, and that is part of this format: the Device
//! daemon writes the boot image to the start of the boot partition,
//! zero-fills the rest of the partition ([`OsVerifier::boot_tail`]) before
//! it switches Slots, and its read-back checks that this rest is zero as well
//! as the image's hash. Without the fill, those clusters would still hold
//! what the old OS left there.
//!
//! The layout has one version number, the last byte of [`MAGIC`], read before
//! anything is parsed and signed with the manifest. Its first bytes name the
//! kind: an App package head under an OS Begin (or the reverse) fails on its
//! magic.

use package_signing::{HeadFormat, Kind};
use protocol::{Sha256Hash, SoftwareVersion};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod verify;

// The key files, the trusted keys and the errors are shared with the App
// package.
pub use package_signing::{
    DEV_PUBLIC_KEY, FormatError, KeyError, PayloadReadError, ReadError as PackageError,
    SignatureError, SigningKey, StreamError, TrustedKeys, VerifyingKey, read_signing_key,
    read_verifying_key, write_key_pair,
};
pub use verify::{OsCheck, OsPart, OsVerifier, OsVerifyError, PartitionSizes, Pieces};

/// The version of the package layout, the last byte of [`MAGIC`].
pub const LAYOUT_VERSION: u8 = 1;

/// The first bytes of every OS package.
pub const MAGIC: [u8; 7] = *b"TTOS\0\0\x01";

const _: () = assert!(MAGIC[6] == LAYOUT_VERSION);

/// The largest manifest a head may announce; a real one is under 100 bytes.
pub const MAX_MANIFEST_LEN: u32 = 4 * 1024;

/// The largest payload a package may carry: both images filling the
/// Device's partitions ([`PartitionSizes::DEVICE`]). A program that reads a
/// package file need not read further than this past its head.
pub const MAX_PAYLOAD_LEN: u64 = PartitionSizes::DEVICE.boot + PartitionSizes::DEVICE.root;

/// The hardware a package for the Spotify Car Thing names.
pub const HARDWARE: &str = "superbird";

/// The unit in which the packer trims the boot image.
pub const BOOT_BLOCK_LEN: usize = 4096;

/// The OS kind of package, for the shared head and package
/// (`package-signing`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {}

impl Kind for Os {
    const FORMAT: HeadFormat = HeadFormat {
        magic: &MAGIC,
        max_manifest_len: MAX_MANIFEST_LEN,
    };
    type Manifest = OsManifest;
    type Check = OsCheck;

    /// The check a Device with the Device's partitions
    /// ([`PartitionSizes::DEVICE`]) makes.
    fn check(manifest: &OsManifest) -> Result<OsCheck, OsVerifyError> {
        OsCheck::new(manifest, PartitionSizes::DEVICE)
    }
}

/// The signed head of a package: the package file before the payload. It
/// travels as [`SignedOsManifest::to_bytes`], opaque to the update protocol.
pub type SignedOsManifest = package_signing::SignedManifest<Os>;

/// A whole package: the signed head and the payload, the boot image then the
/// root image. Made by [`build`]; [`OsPackage::check_payload`] is the
/// payload check a Device makes.
pub type OsPackage = package_signing::Package<Os>;

/// The length and SHA-256 of one image of the payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub len: u64,
    pub sha256: Sha256Hash,
}

impl Part {
    fn of(image: &[u8]) -> Self {
        Self {
            len: image.len() as u64,
            sha256: Sha256Hash(Sha256::digest(image).into()),
        }
    }
}

/// What a package says about the TinyThing OS it carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsManifest {
    /// The TinyThing OS version, as its os-release states it.
    pub version: SoftwareVersion,
    /// The hardware the images are for; [`HARDWARE`] today.
    pub hardware: String,
    /// The boot image, as trimmed; the payload starts with it.
    pub boot: Part,
    /// The root image; the payload ends with it.
    pub root: Part,
}

impl OsManifest {
    /// Which OS this is: the SHA-256 of the boot image's SHA-256 followed by
    /// the root image's. The hash a Device reports for the OS
    /// (`PackageIdentity.sha256`), refuses again after a failed trial
    /// (FailedBefore) and records in `tt_os_<slot>`.
    #[must_use]
    pub fn identity_sha256(&self) -> Sha256Hash {
        let mut hasher = Sha256::new();
        hasher.update(self.boot.sha256.0);
        hasher.update(self.root.sha256.0);
        Sha256Hash(hasher.finalize().into())
    }

    /// How long the payload is: the boot image, then the root image (at
    /// most `u64::MAX`, for a manifest no Device would take).
    #[must_use]
    pub fn payload_len(&self) -> u64 {
        self.boot.len.saturating_add(self.root.len)
    }
}

/// The boot image without its trailing zero blocks: up to the end of the
/// last 4 KiB block ([`BOOT_BLOCK_LEN`]) that holds a non-zero byte, or to the
/// end of the image when that block is its short last one. An image of
/// nothing but zeros trims to nothing. What is cut off a Device writes back
/// as zeros (see the crate's docs).
#[must_use]
pub fn trim_boot_image(image: &[u8]) -> &[u8] {
    let blocks = image.chunks(BOOT_BLOCK_LEN);
    let kept = blocks
        .enumerate()
        .filter(|(_, block)| block.iter().any(|&byte| byte != 0))
        .map(|(index, _)| index + 1)
        .next_back()
        .unwrap_or(0);
    &image[..(kept * BOOT_BLOCK_LEN).min(image.len())]
}

/// Why a package cannot be built from the images given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BuildError {
    #[error("the boot image holds nothing but zeros")]
    EmptyBoot,
    #[error("the root image is empty")]
    EmptyRoot,
}

/// Packs the two images and signs them with `key`. The boot image is
/// trimmed ([`trim_boot_image`]); the manifest records the trimmed length.
pub fn build(
    version: SoftwareVersion,
    boot_image: &[u8],
    root_image: &[u8],
    key: &SigningKey,
) -> Result<OsPackage, BuildError> {
    let boot = trim_boot_image(boot_image);
    if boot.is_empty() {
        return Err(BuildError::EmptyBoot);
    }
    if root_image.is_empty() {
        return Err(BuildError::EmptyRoot);
    }
    let manifest = OsManifest {
        version,
        hardware: HARDWARE.to_owned(),
        boot: Part::of(boot),
        root: Part::of(root_image),
    };
    Ok(OsPackage::sign(manifest, [boot, root_image].concat(), key))
}
