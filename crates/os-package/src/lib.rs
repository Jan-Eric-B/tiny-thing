//! The OS package of an OS update: one file that carries a new TinyThing OS
//! (the boot partition and the root partition of one Slot) and a signature
//! over what it claims to be.
//!
//! It is laid out like the App package (`app-package`, with the head shared
//! through `package-signing`), all integers little-endian:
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
//! hardware and the sizes of its parts against its partitions before any
//! payload byte arrives ([`OsVerifier::begin`]). The manifest records the
//! length and SHA-256 of each part and of the whole payload, so the signature
//! covers every byte; the [`OsVerifier`] checks each part as soon as it has
//! arrived whole, so a damaged boot image is found before the root image is
//! written.
//!
//! The boot image is trimmed by the packer ([`trim_boot_image`]): the FAT
//! image of a 64 MiB partition is mostly zeros, and everything after its last
//! non-zero 4 KiB block is not sent. The Device writes the trimmed image to
//! the start of the boot partition; zeros after it are zeros that FAT reads
//! as free space, so what the old OS left there is never read.
//!
//! The layout has one version number, the last byte of [`MAGIC`], read before
//! anything is parsed and signed with the manifest. Its first bytes name the
//! kind: an App package head under an OS Begin (or the reverse) fails on its
//! magic.

use std::io::{self, Read, Write};

use package_signing::{HeadFormat, SignedHead};
use protocol::{Sha256Hash, SoftwareVersion};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod verify;

pub use package_signing::{
    DEV_PUBLIC_KEY, FormatError, KeyError, ReadError as PackageError, SigningKey, TrustedKeys,
    VerifyingKey, read_signing_key, read_verifying_key,
};
pub use verify::{OsPart, OsVerifier, OsVerifyError, PartitionSizes};

/// The version of the package layout, the last byte of [`MAGIC`].
pub const LAYOUT_VERSION: u8 = 1;

/// The first bytes of every OS package.
pub const MAGIC: [u8; 7] = *b"TTOS\0\0\x01";

const _: () = assert!(MAGIC[6] == LAYOUT_VERSION);

/// The largest manifest a head may announce; a real one is under 150 bytes.
pub const MAX_MANIFEST_LEN: u32 = 4 * 1024;

/// The hardware a package for the Spotify Car Thing names.
pub const HARDWARE: &str = "superbird";

/// The unit in which the packer trims the boot image.
pub const BOOT_BLOCK_LEN: usize = 4096;

static HEAD_FORMAT: HeadFormat = HeadFormat {
    magic: &MAGIC,
    max_manifest_len: MAX_MANIFEST_LEN,
};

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
    /// The boot image, as trimmed.
    pub boot: Part,
    pub root: Part,
    /// The payload is the boot image, then the root image.
    pub payload_len: u64,
    /// The hash of the whole payload: what the Device reports as the hash of
    /// the OS (`PackageIdentity::sha256`).
    pub payload_sha256: Sha256Hash,
}

/// The signed head of a package: the package file before the payload. It
/// travels as [`SignedOsManifest::to_bytes`], opaque to the update protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedOsManifest {
    /// The manifest bytes as signed, and the signature.
    head: SignedHead,
    /// The same manifest, decoded.
    manifest: OsManifest,
}

impl SignedOsManifest {
    /// Signs `manifest` with `key`.
    #[must_use]
    pub fn sign(manifest: OsManifest, key: &SigningKey) -> Self {
        let manifest_bytes = postcard::to_stdvec(&manifest).expect("a manifest always encodes");
        Self {
            head: SignedHead::sign(&HEAD_FORMAT, manifest_bytes, key),
            manifest,
        }
    }

    /// The head as it starts the package file.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.head.to_bytes()
    }

    /// Reads a head written by [`SignedOsManifest::to_bytes`], and nothing
    /// after it. Checks the layout only; the signature is the
    /// [`OsVerifier`]'s.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, FormatError> {
        Self::decode(SignedHead::from_bytes(&HEAD_FORMAT, bytes)?)
    }

    /// Reads the head off the front of `reader`, leaving the payload.
    fn read_from(reader: &mut impl Read) -> Result<Self, PackageError> {
        Ok(Self::decode(SignedHead::read_from(&HEAD_FORMAT, reader)?)?)
    }

    fn decode(head: SignedHead) -> Result<Self, FormatError> {
        let manifest =
            postcard::from_bytes(head.manifest_bytes()).map_err(|_| FormatError::Malformed)?;
        Ok(Self { head, manifest })
    }

    /// The manifest as the head states it; trust it only after
    /// [`OsVerifier::begin`].
    #[must_use]
    pub fn manifest(&self) -> &OsManifest {
        &self.manifest
    }

    /// The public key the head says signed it.
    #[must_use]
    pub fn signer(&self) -> &[u8; 32] {
        self.head.signer()
    }
}

/// The boot image without its trailing zero blocks: up to the end of the
/// last 4 KiB block ([`BOOT_BLOCK_LEN`]) that holds a non-zero byte, or to the
/// end of the image when that block is its short last one. An image of
/// nothing but zeros trims to nothing.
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

/// A whole package: the signed head and the payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsPackage {
    signed_manifest: SignedOsManifest,
    /// The boot image, then the root image.
    payload: Vec<u8>,
}

/// Why a package cannot be built from the images given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BuildError {
    #[error("the boot image holds nothing but zeros")]
    EmptyBoot,
    #[error("the root image is empty")]
    EmptyRoot,
}

impl OsPackage {
    /// Packs the two images and signs them with `key`. The boot image is
    /// trimmed ([`trim_boot_image`]); the manifest records the trimmed length.
    pub fn build(
        version: SoftwareVersion,
        boot_image: &[u8],
        root_image: &[u8],
        key: &SigningKey,
    ) -> Result<Self, BuildError> {
        let boot = trim_boot_image(boot_image);
        if boot.is_empty() {
            return Err(BuildError::EmptyBoot);
        }
        if root_image.is_empty() {
            return Err(BuildError::EmptyRoot);
        }
        let payload = [boot, root_image].concat();
        let manifest = OsManifest {
            version,
            hardware: HARDWARE.to_owned(),
            boot: Part::of(boot),
            root: Part::of(root_image),
            payload_len: payload.len() as u64,
            payload_sha256: Sha256Hash(Sha256::digest(&payload).into()),
        };
        Ok(Self {
            signed_manifest: SignedOsManifest::sign(manifest, key),
            payload,
        })
    }

    /// Writes the package file: the head, then the payload.
    pub fn write_to(&self, writer: &mut impl Write) -> io::Result<()> {
        writer.write_all(&self.signed_manifest.to_bytes())?;
        writer.write_all(&self.payload)
    }

    /// Reads a package file. Checks its layout only, not the signature: that
    /// is the Device daemon's [`OsVerifier`].
    pub fn read_from(mut reader: impl Read) -> Result<Self, PackageError> {
        let signed_manifest = SignedOsManifest::read_from(&mut reader)?;
        let mut payload = Vec::new();
        reader.read_to_end(&mut payload)?;
        Ok(Self {
            signed_manifest,
            payload,
        })
    }

    #[must_use]
    pub fn signed_manifest(&self) -> &SignedOsManifest {
        &self.signed_manifest
    }

    /// The manifest as the package states it, not checked against a key.
    #[must_use]
    pub fn manifest(&self) -> &OsManifest {
        self.signed_manifest.manifest()
    }

    /// The payload: the boot image, then the root image.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// The boot image as the payload holds it, as far as the manifest says it
    /// goes (all of it, in a package that passes [`OsPackage::check_payload`]).
    #[must_use]
    pub fn boot(&self) -> &[u8] {
        let end = usize::try_from(self.manifest().boot.len)
            .map_or(self.payload.len(), |len| len.min(self.payload.len()));
        &self.payload[..end]
    }

    /// The root image: what follows the boot image.
    #[must_use]
    pub fn root(&self) -> &[u8] {
        &self.payload[self.boot().len()..]
    }

    /// Whether the payload is what the manifest states: a manifest that
    /// agrees with itself and names the right hardware, parts and payload of
    /// the stated lengths and hashes. A Device refuses a package that fails
    /// this, so a program that sends one can find out first: it runs the same
    /// check the [`OsVerifier`] makes of the payload, with the same answers.
    /// Says nothing about the signature (that needs a trusted key) nor about
    /// the partitions (that needs the Device).
    pub fn check_payload(&self) -> Result<(), OsVerifyError> {
        verify::check_payload(self.manifest(), &self.payload)
    }
}
