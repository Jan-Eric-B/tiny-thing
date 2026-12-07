//! What the signed Device update packages have in common, so that the App
//! package (`app-package`) and the OS package (`os-package`) check a head
//! and a payload in one way.
//!
//! A package starts with a head, laid out the same for every kind, all
//! integers little-endian:
//!
//! | Bytes | Content |
//! | --- | --- |
//! | m | the kind's magic; its last byte is the layout version |
//! | 4 | length of the manifest, at most the kind's cap |
//! | n | the manifest, postcard (the kind's own type) |
//! | 32 | the Ed25519 public key that signed it |
//! | 64 | the Ed25519 signature over the magic followed by the manifest bytes |
//!
//! The magic names the kind (`TTAPP`, `TTOS`) and is signed with the
//! manifest, so a head of one kind is refused as the other on its first
//! bytes, and a signature made for one kind never verifies as the other.
//!
//! This crate knows nothing of what a manifest says: a [`SignedHead`] holds
//! its bytes, a [`StreamCheck`] holds the length and hash a part of the
//! payload must end with.

use std::io::{self, Read};

use ed25519_dalek::{Signature, Signer};
use protocol::Sha256Hash;
use sha2::{Digest, Sha256};

pub use ed25519_dalek::{SigningKey, VerifyingKey};
pub use keys::{KeyError, TrustedKeys, read_signing_key, read_verifying_key, write_key_pair};

mod keys;

/// The public half of the dev update key, `keys/dev/app-update.pub`: it signs
/// App and OS packages alike. Only dev images trust it; a release image must
/// not (ticket 15).
pub const DEV_PUBLIC_KEY: [u8; 32] = [
    0xb7, 0xd1, 0x7e, 0x81, 0x84, 0xe9, 0x33, 0xf4, 0xe2, 0x07, 0xbb, 0x5d, 0x38, 0xb5, 0x63, 0x0b,
    0xc1, 0x1e, 0x2f, 0x63, 0x72, 0xdb, 0x42, 0xb9, 0xaa, 0x8b, 0x60, 0xae, 0xe1, 0x0c, 0xd2, 0x72,
];

/// How the head of one kind of package starts.
#[derive(Debug, PartialEq, Eq)]
pub struct HeadFormat {
    /// The first bytes of every package of this kind; the last byte is the
    /// layout version, the bytes before it name the kind.
    pub magic: &'static [u8],
    /// The largest manifest a head may announce.
    pub max_manifest_len: u32,
}

impl HeadFormat {
    fn name(&self) -> &[u8] {
        &self.magic[..self.magic.len() - 1]
    }

    fn layout(&self) -> u8 {
        self.magic[self.magic.len() - 1]
    }
}

/// The head of a package: a manifest as signed, and who signed it. The
/// signature is checked by [`SignedHead::verify`], not by reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedHead {
    format: &'static HeadFormat,
    /// The manifest bytes exactly as signed.
    manifest_bytes: Vec<u8>,
    signer: [u8; 32],
    signature: [u8; 64],
}

impl SignedHead {
    /// Signs `manifest_bytes` (and the magic before them) with `key`.
    #[must_use]
    pub fn sign(format: &'static HeadFormat, manifest_bytes: Vec<u8>, key: &SigningKey) -> Self {
        let signature = key.sign(&signed_bytes(format, &manifest_bytes));
        Self {
            format,
            manifest_bytes,
            signer: key.verifying_key().to_bytes(),
            signature: signature.to_bytes(),
        }
    }

    /// The head as it starts the package file.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let magic = self.format.magic;
        let mut bytes = Vec::with_capacity(magic.len() + 4 + self.manifest_bytes.len() + 32 + 64);
        bytes.extend_from_slice(magic);
        bytes.extend_from_slice(&(self.manifest_bytes.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&self.manifest_bytes);
        bytes.extend_from_slice(&self.signer);
        bytes.extend_from_slice(&self.signature);
        bytes
    }

    /// Reads the head off the front of `reader`, leaving what follows (the
    /// payload). Checks the layout only; the signature is
    /// [`SignedHead::verify`]'s.
    pub fn read_from(
        format: &'static HeadFormat,
        reader: &mut impl Read,
    ) -> Result<Self, ReadError> {
        let mut magic = vec![0; format.magic.len()];
        read_exact(reader, &mut magic)?;
        if magic[..format.name().len()] != *format.name() {
            return Err(FormatError::NotAPackage.into());
        }
        let layout = magic[format.name().len()];
        if layout != format.layout() {
            return Err(FormatError::UnsupportedLayout { layout }.into());
        }
        let manifest_len = u32::from_le_bytes(read_array(reader)?);
        if manifest_len > format.max_manifest_len {
            return Err(FormatError::Malformed.into());
        }
        let mut manifest_bytes = vec![0; manifest_len as usize];
        read_exact(reader, &mut manifest_bytes)?;
        Ok(Self {
            format,
            manifest_bytes,
            signer: read_array(reader)?,
            signature: read_array(reader)?,
        })
    }

    /// Reads a head written by [`SignedHead::to_bytes`], and nothing after
    /// it.
    pub fn from_bytes(format: &'static HeadFormat, bytes: &[u8]) -> Result<Self, FormatError> {
        let mut rest = bytes;
        let head = match Self::read_from(format, &mut rest) {
            Ok(head) => head,
            Err(ReadError::Format(error)) => return Err(error),
            // Reading a slice fails only at its end.
            Err(ReadError::Io(_)) => return Err(FormatError::Truncated),
        };
        if !rest.is_empty() {
            return Err(FormatError::Malformed);
        }
        Ok(head)
    }

    /// Whether the head was signed by a key in `trusted`, over exactly these
    /// manifest bytes.
    pub fn verify(&self, trusted: &TrustedKeys) -> Result<(), SignatureError> {
        if trusted.keys.is_empty() {
            return Err(SignatureError::NoTrustedKeys);
        }
        let signer = trusted
            .keys
            .iter()
            .find(|key| key.as_bytes() == &self.signer)
            .ok_or(SignatureError::UntrustedKey)?;
        signer
            .verify_strict(
                &signed_bytes(self.format, &self.manifest_bytes),
                &Signature::from_bytes(&self.signature),
            )
            .map_err(|_| SignatureError::BadSignature)
    }

    /// The manifest bytes exactly as signed; decode them only after
    /// [`SignedHead::verify`] if the answer matters.
    #[must_use]
    pub fn manifest_bytes(&self) -> &[u8] {
        &self.manifest_bytes
    }

    /// The public key the head says signed it.
    #[must_use]
    pub fn signer(&self) -> &[u8; 32] {
        &self.signer
    }
}

/// What the signature covers: the magic bytes, then the manifest.
fn signed_bytes(format: &HeadFormat, manifest: &[u8]) -> Vec<u8> {
    [format.magic, manifest].concat()
}

/// A package file, or a head, that is not laid out as one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FormatError {
    /// The first bytes are not this kind's magic (another kind of package,
    /// or no package).
    #[error("not a package of the expected kind (wrong magic bytes)")]
    NotAPackage,
    /// A package layout this program does not read (a newer one, say).
    #[error("package layout {layout} is not one this program reads")]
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
pub enum ReadError {
    #[error(transparent)]
    Format(#[from] FormatError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

fn read_exact(reader: &mut impl Read, buffer: &mut [u8]) -> Result<(), ReadError> {
    reader.read_exact(buffer).map_err(|error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            FormatError::Truncated.into()
        } else {
            error.into()
        }
    })
}

fn read_array<const N: usize>(reader: &mut impl Read) -> Result<[u8; N], ReadError> {
    let mut array = [0; N];
    read_exact(reader, &mut array)?;
    Ok(array)
}

/// Why a head's signature is not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SignatureError {
    /// The Device trusts no update key at all, so it takes no update.
    #[error("this Device trusts no update key")]
    NoTrustedKeys,
    /// Signed by a key this Device does not trust.
    #[error("the package is signed with a key this Device does not trust")]
    UntrustedKey,
    /// The signature does not match the manifest.
    #[error("the package signature does not match its manifest")]
    BadSignature,
}

/// The check of a stretch of payload that arrives in chunks against the
/// length and SHA-256 a manifest states for it.
#[derive(Debug)]
pub struct StreamCheck {
    expected_len: u64,
    expected_sha256: Sha256Hash,
    received: u64,
    hasher: Sha256,
}

impl StreamCheck {
    #[must_use]
    pub fn new(len: u64, sha256: Sha256Hash) -> Self {
        Self {
            expected_len: len,
            expected_sha256: sha256,
            received: 0,
            hasher: Sha256::new(),
        }
    }

    /// The next chunk. A stretch that runs past its length is refused here,
    /// as soon as it does.
    pub fn update(&mut self, chunk: &[u8]) -> Result<(), StreamError> {
        let received = self.received + chunk.len() as u64;
        if received > self.expected_len {
            return Err(StreamError::Length {
                expected: self.expected_len,
                received,
            });
        }
        self.received = received;
        self.hasher.update(chunk);
        Ok(())
    }

    /// How many bytes are still to come.
    #[must_use]
    pub fn remaining(&self) -> u64 {
        self.expected_len - self.received
    }

    /// The end of the stretch: checks its length and hash.
    pub fn finish(self) -> Result<(), StreamError> {
        if self.received != self.expected_len {
            return Err(StreamError::Length {
                expected: self.expected_len,
                received: self.received,
            });
        }
        if Sha256Hash(self.hasher.finalize().into()) != self.expected_sha256 {
            return Err(StreamError::HashMismatch);
        }
        Ok(())
    }
}

/// Why a stretch of payload is not what its manifest states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StreamError {
    /// It ended early (at the end) or ran past its length (as it arrived).
    #[error("{received} bytes, the manifest says {expected}")]
    Length { expected: u64, received: u64 },
    #[error("does not match the hash in the manifest")]
    HashMismatch,
}
