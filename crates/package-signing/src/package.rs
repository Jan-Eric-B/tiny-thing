//! A whole package (head and payload) and the check of a payload against
//! its manifest.

use std::io::{self, Read, Write};

use protocol::MAX_UPDATE_CHUNK;

use crate::{Kind, ReadError, SignedManifest, SigningKey};

/// The check of a payload against a manifest, fed the payload in chunks as
/// it arrives. Once it returns an error the payload is refused; there is no
/// going on after one.
pub trait PayloadCheck {
    type Error;

    /// The next chunk of the payload.
    fn update(&mut self, chunk: &[u8]) -> Result<(), Self::Error>;

    /// The end of the payload.
    fn finish(self) -> Result<(), Self::Error>;
}

/// Why a payload of kind `K` is not what its manifest states.
pub type PayloadError<K> = <<K as Kind>::Check as PayloadCheck>::Error;

/// A whole package: the signed head and the payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package<K: Kind> {
    signed_manifest: SignedManifest<K>,
    payload: Vec<u8>,
}

impl<K: Kind> Package<K> {
    /// Signs `manifest` with `key` and puts `payload` after it. Whether the
    /// two agree is [`Package::check_payload`]'s question.
    #[must_use]
    pub fn sign(manifest: K::Manifest, payload: Vec<u8>, key: &SigningKey) -> Self {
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

    /// Reads a package file into memory. Checks its layout only, not the
    /// signature nor the payload.
    pub fn read_from(mut reader: impl Read) -> Result<Self, ReadError> {
        let signed_manifest = SignedManifest::read_from(&mut reader)?;
        let mut payload = Vec::new();
        reader.read_to_end(&mut payload)?;
        Ok(Self {
            signed_manifest,
            payload,
        })
    }

    #[must_use]
    pub fn signed_manifest(&self) -> &SignedManifest<K> {
        &self.signed_manifest
    }

    /// The manifest as the package states it, not checked against a key.
    #[must_use]
    pub fn manifest(&self) -> &K::Manifest {
        self.signed_manifest.manifest()
    }

    #[must_use]
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// Whether the payload is what the manifest states. A Device refuses a
    /// package that fails this, so a program that sends one can find out
    /// first: it runs the kind's [`PayloadCheck`], the one the Device runs,
    /// with the same answers. Says nothing about the signature: that needs a
    /// trusted key.
    pub fn check_payload(&self) -> Result<(), PayloadError<K>> {
        let mut check = K::check(self.manifest())?;
        check.update(&self.payload)?;
        check.finish()
    }
}

impl<K: Kind> SignedManifest<K> {
    /// [`Package::check_payload`] of the payload `reader` holds (the rest of
    /// a package file after [`SignedManifest::read_from`], say), read in
    /// chunks of at most [`MAX_UPDATE_CHUNK`] so a large payload is never
    /// held in memory whole. A payload that runs past its length is refused
    /// as soon as it does, so a reader is not read far past it.
    pub fn check_payload_from(
        &self,
        mut reader: impl Read,
    ) -> Result<(), PayloadReadError<PayloadError<K>>> {
        let mut check = K::check(self.manifest()).map_err(PayloadReadError::Payload)?;
        let mut buffer = vec![0; MAX_UPDATE_CHUNK];
        loop {
            let len = match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(len) => len,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            };
            check
                .update(&buffer[..len])
                .map_err(PayloadReadError::Payload)?;
        }
        check.finish().map_err(PayloadReadError::Payload)
    }
}

/// Why a payload streamed from a reader is not accepted.
#[derive(Debug, thiserror::Error)]
pub enum PayloadReadError<E> {
    /// It is not what the manifest states.
    #[error(transparent)]
    Payload(E),
    /// It could not be read.
    #[error(transparent)]
    Io(#[from] io::Error),
}
