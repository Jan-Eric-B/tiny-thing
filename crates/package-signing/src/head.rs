//! The head of a package: the kind's magic, the manifest as signed, the
//! signer and the signature.

use std::fmt::Debug;
use std::io::{self, Read};

use ed25519_dalek::{Signature, Signer};
use protocol::RefusedReason;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::package::{PayloadCheck, PayloadError};
use crate::{SigningKey, TrustedKeys};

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

/// One kind of package (App, OS): what it adds to the shared head and
/// package. Implemented by a type that is only a name (an empty enum).
pub trait Kind {
    /// How its head starts.
    const FORMAT: HeadFormat;
    /// What its head says about the payload, encoded with postcard.
    type Manifest: Serialize + DeserializeOwned + Clone + Debug + PartialEq + Eq;
    /// The check of a payload against a manifest, without the signature.
    type Check: PayloadCheck;

    /// Starts the check of a payload `manifest` describes; refuses a
    /// manifest no payload can match (one over the kind's caps, say).
    fn check(manifest: &Self::Manifest) -> Result<Self::Check, PayloadError<Self>>;
}

/// The head of a package: a manifest as signed, and who signed it. It
/// travels as [`SignedManifest::to_bytes`], opaque to the update protocol.
/// The signature is checked by [`SignedManifest::verify`], not by reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedManifest<K: Kind> {
    /// The manifest bytes exactly as signed.
    manifest_bytes: Vec<u8>,
    signer: [u8; 32],
    signature: [u8; 64],
    /// The same manifest, decoded.
    manifest: K::Manifest,
}

impl<K: Kind> SignedManifest<K> {
    /// Signs `manifest` (and the magic before it) with `key`.
    #[must_use]
    pub fn sign(manifest: K::Manifest, key: &SigningKey) -> Self {
        let manifest_bytes = postcard::to_stdvec(&manifest).expect("a manifest always encodes");
        let signature = key.sign(&signed_bytes(&K::FORMAT, &manifest_bytes));
        Self {
            manifest_bytes,
            signer: key.verifying_key().to_bytes(),
            signature: signature.to_bytes(),
            manifest,
        }
    }

    /// The head as it starts the package file.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let magic = K::FORMAT.magic;
        let mut bytes = Vec::with_capacity(magic.len() + 4 + self.manifest_bytes.len() + 32 + 64);
        bytes.extend_from_slice(magic);
        bytes.extend_from_slice(&(self.manifest_bytes.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&self.manifest_bytes);
        bytes.extend_from_slice(&self.signer);
        bytes.extend_from_slice(&self.signature);
        bytes
    }

    /// Reads the head off the front of `reader`, leaving what follows (the
    /// payload), so a program can hold the head and stream the payload.
    /// Checks the layout only; the signature is [`SignedManifest::verify`]'s.
    pub fn read_from(reader: &mut impl Read) -> Result<Self, ReadError> {
        let format = &K::FORMAT;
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
        let signer = read_array(reader)?;
        let signature = read_array(reader)?;
        let manifest = postcard::from_bytes(&manifest_bytes).map_err(|_| FormatError::Malformed)?;
        Ok(Self {
            manifest_bytes,
            signer,
            signature,
            manifest,
        })
    }

    /// Reads a head written by [`SignedManifest::to_bytes`], and nothing
    /// after it.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, FormatError> {
        let mut rest = bytes;
        let head = match Self::read_from(&mut rest) {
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

    /// The manifest, if the head was signed by a key in `trusted` over
    /// exactly these manifest bytes.
    pub fn verify(&self, trusted: &TrustedKeys) -> Result<&K::Manifest, SignatureError> {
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
                &signed_bytes(&K::FORMAT, &self.manifest_bytes),
                &Signature::from_bytes(&self.signature),
            )
            .map_err(|_| SignatureError::BadSignature)?;
        Ok(&self.manifest)
    }

    /// The manifest as the head states it; trust it only after
    /// [`SignedManifest::verify`].
    #[must_use]
    pub fn manifest(&self) -> &K::Manifest {
        &self.manifest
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

/// What a Device reports for a signature it does not accept, whatever the
/// kind of package.
impl From<SignatureError> for RefusedReason {
    fn from(error: SignatureError) -> Self {
        match error {
            SignatureError::NoTrustedKeys | SignatureError::UntrustedKey => Self::UntrustedKey,
            SignatureError::BadSignature => Self::BadSignature,
        }
    }
}
