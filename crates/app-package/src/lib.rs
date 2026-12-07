//! The Device app package of an App update: one file that carries a new
//! Device app and a signature over what it claims to be.
//!
//! Layout, all integers little-endian:
//!
//! | Bytes | Content |
//! | --- | --- |
//! | 8 | [`MAGIC`], `TTAPP\0\0\x01`; the last byte is the [`LAYOUT_VERSION`] |
//! | 4 | length of the manifest, at most [`MAX_MANIFEST_LEN`] |
//! | n | the [`Manifest`], postcard |
//! | 32 | the Ed25519 public key that signed it |
//! | 64 | the Ed25519 signature over [`MAGIC`] followed by the manifest bytes |
//! | `payload_len` | the payload: the Device app's ELF binary, unchanged |
//!
//! Everything before the payload is the head, a [`SignedManifest`]: the
//! Tray app sends it at Begin, and the Device daemon checks its signature
//! before any payload byte arrives ([`Verifier::begin`]). The manifest
//! records the payload's length and SHA-256, so the signature covers the
//! payload too; [`Verifier::finish`] checks both at End.
//!
//! The layout has one version number, the last byte of [`MAGIC`]: it sits at
//! a fixed offset, is read before anything is parsed, covers the head's
//! layout as well as the manifest's fields, and is signed with the manifest.
//! A Device daemon refuses every other version, so a Tray app must keep
//! writing a layout the Devices it updates can read.

use std::io::{self, Read, Write};

use ed25519_dalek::{Signature, Signer};
use protocol::Sha256Hash;
use protocol::SoftwareVersion;
use protocol::local::LocalProtocolVersion;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use ed25519_dalek::{SigningKey, VerifyingKey};
pub use keys::{KeyError, TrustedKeys, read_signing_key, read_verifying_key, write_key_pair};

mod keys;

/// The version of the package layout, the last byte of [`MAGIC`].
pub const LAYOUT_VERSION: u8 = 1;

/// The first bytes of every package.
pub const MAGIC: [u8; 8] = *b"TTAPP\0\0\x01";

const _: () = assert!(MAGIC[7] == LAYOUT_VERSION);

/// The part of [`MAGIC`] that names the file, before the layout version.
const MAGIC_NAME: &[u8] = b"TTAPP\0\0";

/// The largest manifest a head may announce; a real one is under 100 bytes.
pub const MAX_MANIFEST_LEN: u32 = 4 * 1024;

/// The largest payload a package may announce: 64 MiB, about five times the
/// Device app without its fonts (13 MB), and far below the app partition
/// (192 MB), which holds the current, the previous and the staged Device app.
pub const MAX_PAYLOAD_LEN: u64 = 64 * 1024 * 1024;

/// The public half of the dev App update key, `keys/dev/app-update.pub`.
/// Only dev images trust it; a release image must not (ticket 15).
pub const DEV_PUBLIC_KEY: [u8; 32] = [
    0xb7, 0xd1, 0x7e, 0x81, 0x84, 0xe9, 0x33, 0xf4, 0xe2, 0x07, 0xbb, 0x5d, 0x38, 0xb5, 0x63, 0x0b,
    0xc1, 0x1e, 0x2f, 0x63, 0x72, 0xdb, 0x42, 0xb9, 0xaa, 0x8b, 0x60, 0xae, 0xe1, 0x0c, 0xd2, 0x72,
];

/// What a package says about the Device app it carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// The Device app's version, as it reports it.
    pub version: SoftwareVersion,
    /// The Rust target the payload was built for.
    pub target: String,
    pub payload_len: u64,
    pub payload_sha256: Sha256Hash,
    /// The messages this Device app speaks with the Device daemon; the daemon
    /// refuses a package that does not match its own.
    pub local_protocol: LocalProtocolVersion,
}

/// What the packer is told about the Device app; the rest of the
/// [`Manifest`] comes from the payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    pub version: SoftwareVersion,
    pub target: String,
    pub local_protocol: LocalProtocolVersion,
}

/// The signed head of a package: the package file before the payload. It
/// travels as [`SignedManifest::to_bytes`], opaque to the update protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedManifest {
    /// The manifest bytes exactly as signed.
    manifest_bytes: Vec<u8>,
    /// The same, decoded.
    manifest: Manifest,
    signer: [u8; 32],
    signature: [u8; 64],
}

impl SignedManifest {
    /// Signs `manifest` with `key`.
    #[must_use]
    pub fn sign(manifest: Manifest, key: &SigningKey) -> Self {
        let manifest_bytes = postcard::to_stdvec(&manifest).expect("a manifest always encodes");
        let signature = key.sign(&signed_bytes(&manifest_bytes));
        Self {
            manifest_bytes,
            manifest,
            signer: key.verifying_key().to_bytes(),
            signature: signature.to_bytes(),
        }
    }

    /// The head as it starts the package file.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(MAGIC.len() + 4 + self.manifest_bytes.len() + 32 + 64);
        bytes.extend_from_slice(&MAGIC);
        bytes.extend_from_slice(&(self.manifest_bytes.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&self.manifest_bytes);
        bytes.extend_from_slice(&self.signer);
        bytes.extend_from_slice(&self.signature);
        bytes
    }

    /// Reads a head written by [`SignedManifest::to_bytes`], and nothing
    /// after it. Checks the layout only; the signature is the
    /// [`Verifier`]'s.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, FormatError> {
        let mut rest = bytes;
        let head = match Self::read_from(&mut rest) {
            Ok(head) => head,
            Err(PackageError::Format(error)) => return Err(error),
            // Reading a slice fails only at its end.
            Err(PackageError::Io(_)) => return Err(FormatError::Truncated),
        };
        if !rest.is_empty() {
            return Err(FormatError::Malformed);
        }
        Ok(head)
    }

    /// Reads the head off the front of `reader`, leaving the payload.
    fn read_from(reader: &mut impl Read) -> Result<Self, PackageError> {
        let magic: [u8; 8] = read_array(reader)?;
        if &magic[..MAGIC_NAME.len()] != MAGIC_NAME {
            return Err(FormatError::NotAPackage.into());
        }
        let layout = magic[MAGIC_NAME.len()];
        if layout != LAYOUT_VERSION {
            return Err(FormatError::UnsupportedLayout { layout }.into());
        }
        let manifest_len = u32::from_le_bytes(read_array(reader)?);
        if manifest_len > MAX_MANIFEST_LEN {
            return Err(FormatError::Malformed.into());
        }
        let mut manifest_bytes = vec![0; manifest_len as usize];
        read_exact(reader, &mut manifest_bytes)?;
        let manifest = postcard::from_bytes(&manifest_bytes).map_err(|_| FormatError::Malformed)?;
        Ok(Self {
            manifest_bytes,
            manifest,
            signer: read_array(reader)?,
            signature: read_array(reader)?,
        })
    }

    /// The manifest as the head states it; trust it only after
    /// [`Verifier::begin`].
    #[must_use]
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The public key the head says signed it.
    #[must_use]
    pub fn signer(&self) -> &[u8; 32] {
        &self.signer
    }
}

/// A whole package: the signed head and the payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    signed_manifest: SignedManifest,
    payload: Vec<u8>,
}

impl Package {
    /// Packs `payload` (the Device app binary) and signs it with `key`.
    #[must_use]
    pub fn build(payload: Vec<u8>, info: AppInfo, key: &SigningKey) -> Self {
        let manifest = Manifest {
            version: info.version,
            target: info.target,
            payload_len: payload.len() as u64,
            payload_sha256: Sha256Hash(Sha256::digest(&payload).into()),
            local_protocol: info.local_protocol,
        };
        Self {
            signed_manifest: SignedManifest::sign(manifest, key),
            payload,
        }
    }

    /// Writes the package file: the head, then the payload.
    pub fn write_to(&self, writer: &mut impl Write) -> io::Result<()> {
        writer.write_all(&self.signed_manifest.to_bytes())?;
        writer.write_all(&self.payload)
    }

    /// Reads a package file. Checks its layout only, not the signature: that
    /// is the Device daemon's [`Verifier`].
    pub fn read_from(mut reader: impl Read) -> Result<Self, PackageError> {
        let signed_manifest = SignedManifest::read_from(&mut reader)?;
        let mut payload = Vec::new();
        reader.read_to_end(&mut payload)?;
        Ok(Self {
            signed_manifest,
            payload,
        })
    }

    #[must_use]
    pub fn signed_manifest(&self) -> &SignedManifest {
        &self.signed_manifest
    }

    /// The manifest as the package states it, not checked against a key.
    #[must_use]
    pub fn manifest(&self) -> &Manifest {
        self.signed_manifest.manifest()
    }

    #[must_use]
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// Whether the payload is what the manifest states: within
    /// [`MAX_PAYLOAD_LEN`], of the stated length and with the stated hash. A
    /// Device refuses a package that fails this (as damaged or too large), so
    /// a program that sends one can find out first: it runs the same check
    /// the [`Verifier`] makes of the payload, with the same answers. Says
    /// nothing about the signature: that needs a trusted key.
    pub fn check_payload(&self) -> Result<(), VerifyError> {
        let mut check = PayloadCheck::new(self.manifest().clone())?;
        check.update(&self.payload)?;
        check.finish().map(drop)
    }
}

/// A package file, or a head, that is not laid out as one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FormatError {
    #[error("not a Device app package (wrong magic bytes)")]
    NotAPackage,
    /// A package layout this program does not read (a newer one, say).
    #[error("package layout {layout}, this program reads layout 1")]
    UnsupportedLayout { layout: u8 },
    #[error("the package ends inside its head")]
    Truncated,
    /// The manifest cannot be decoded or is too long, or a head has bytes
    /// after it.
    #[error("the package manifest cannot be read")]
    Malformed,
}

/// A package file that cannot be read.
#[derive(Debug, thiserror::Error)]
pub enum PackageError {
    #[error(transparent)]
    Format(#[from] FormatError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

fn read_exact(reader: &mut impl Read, buffer: &mut [u8]) -> Result<(), PackageError> {
    reader.read_exact(buffer).map_err(|error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            FormatError::Truncated.into()
        } else {
            error.into()
        }
    })
}

fn read_array<const N: usize>(reader: &mut impl Read) -> Result<[u8; N], PackageError> {
    let mut array = [0; N];
    read_exact(reader, &mut array)?;
    Ok(array)
}

/// What the signature covers: the magic bytes, then the manifest.
fn signed_bytes(manifest: &[u8]) -> Vec<u8> {
    [&MAGIC[..], manifest].concat()
}

/// Checks one incoming package: the signature at Begin, the payload as it
/// arrives, its length and hash at End. Once it returns an error the package
/// is refused; there is no recovering a Verifier.
#[derive(Debug)]
pub struct Verifier {
    payload: PayloadCheck,
}

impl Verifier {
    /// Checks the signed head of a package. Nothing of the payload is needed
    /// yet, so a foreign package is refused before its first payload byte.
    pub fn begin(signed: &SignedManifest, trusted: &TrustedKeys) -> Result<Self, VerifyError> {
        if trusted.keys.is_empty() {
            return Err(VerifyError::NoTrustedKeys);
        }
        let signer = trusted
            .keys
            .iter()
            .find(|key| key.as_bytes() == &signed.signer)
            .ok_or(VerifyError::UntrustedKey)?;
        signer
            .verify_strict(
                &signed_bytes(&signed.manifest_bytes),
                &Signature::from_bytes(&signed.signature),
            )
            .map_err(|_| VerifyError::BadSignature)?;
        Ok(Self {
            payload: PayloadCheck::new(signed.manifest.clone())?,
        })
    }

    /// The manifest, signature checked; length and hash are checked at
    /// [`Verifier::finish`].
    #[must_use]
    pub fn manifest(&self) -> &Manifest {
        &self.payload.manifest
    }

    /// The next part of the payload. A payload that runs past its announced
    /// length is refused here, as soon as it does.
    pub fn update(&mut self, chunk: &[u8]) -> Result<(), VerifyError> {
        self.payload.update(chunk)
    }

    /// The end of the payload: checks its length and hash, and hands back the
    /// manifest it now matches.
    pub fn finish(self) -> Result<Manifest, VerifyError> {
        self.payload.finish()
    }
}

/// The check of a payload against its manifest, shared by the Device (the
/// [`Verifier`], as the payload arrives) and the sender
/// ([`Package::check_payload`], before it sends): the announced length is
/// within [`MAX_PAYLOAD_LEN`], the payload does not run past it, and at the
/// end it has that length and hash.
#[derive(Debug)]
struct PayloadCheck {
    manifest: Manifest,
    received: u64,
    hasher: Sha256,
}

impl PayloadCheck {
    fn new(manifest: Manifest) -> Result<Self, VerifyError> {
        if manifest.payload_len > MAX_PAYLOAD_LEN {
            return Err(VerifyError::TooLarge {
                payload_len: manifest.payload_len,
            });
        }
        Ok(Self {
            manifest,
            received: 0,
            hasher: Sha256::new(),
        })
    }

    fn update(&mut self, chunk: &[u8]) -> Result<(), VerifyError> {
        let received = self.received + chunk.len() as u64;
        if received > self.manifest.payload_len {
            return Err(VerifyError::Length {
                expected: self.manifest.payload_len,
                received,
            });
        }
        self.received = received;
        self.hasher.update(chunk);
        Ok(())
    }

    fn finish(self) -> Result<Manifest, VerifyError> {
        if self.received != self.manifest.payload_len {
            return Err(VerifyError::Length {
                expected: self.manifest.payload_len,
                received: self.received,
            });
        }
        if Sha256Hash(self.hasher.finalize().into()) != self.manifest.payload_sha256 {
            return Err(VerifyError::HashMismatch);
        }
        Ok(self.manifest)
    }
}

/// Why an App update package is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VerifyError {
    /// The Device trusts no key at all, so it takes no App update.
    #[error("this Device trusts no App update key")]
    NoTrustedKeys,
    /// Signed by a key this Device does not trust.
    #[error("the package is signed with a key this Device does not trust")]
    UntrustedKey,
    /// The signature does not match the manifest.
    #[error("the package signature does not match its manifest")]
    BadSignature,
    /// The manifest announces a payload over [`MAX_PAYLOAD_LEN`].
    #[error("the payload would be {payload_len} bytes, more than a Device app can be")]
    TooLarge { payload_len: u64 },
    /// The payload ended early (at End) or ran past its length (as it
    /// arrived).
    #[error("the payload is {received} bytes, the manifest says {expected}")]
    Length { expected: u64, received: u64 },
    #[error("the payload does not match the hash in the manifest")]
    HashMismatch,
}
