//! A stand-in kind of package, so these tests hold for the App and the OS
//! package alike.

// Each test file uses a part of it.
#![allow(dead_code)]

use package_signing::{
    HeadFormat, Kind, Package, PayloadCheck, SigningKey, StreamCheck, StreamError,
};
use protocol::Sha256Hash;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// A kind of package with a manifest of a name and one hashed payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Demo {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DemoManifest {
    pub name: String,
    pub len: u64,
    pub sha256: Sha256Hash,
}

pub struct DemoCheck(StreamCheck);

impl PayloadCheck for DemoCheck {
    type Error = StreamError;

    fn update(&mut self, chunk: &[u8]) -> Result<(), StreamError> {
        self.0.update(chunk)
    }

    fn finish(self) -> Result<(), StreamError> {
        self.0.finish()
    }
}

impl Kind for Demo {
    const FORMAT: HeadFormat = HeadFormat {
        magic: b"TTDEMO\x01",
        max_manifest_len: 64,
    };
    type Manifest = DemoManifest;
    type Check = DemoCheck;

    fn check(manifest: &DemoManifest) -> Result<DemoCheck, StreamError> {
        Ok(DemoCheck(StreamCheck::new(manifest.len, manifest.sha256)))
    }
}

/// The same kind under another magic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Other {}

impl Kind for Other {
    const FORMAT: HeadFormat = HeadFormat {
        magic: b"TTOTHER\x01",
        max_manifest_len: 64,
    };
    type Manifest = DemoManifest;
    type Check = DemoCheck;

    fn check(manifest: &DemoManifest) -> Result<DemoCheck, StreamError> {
        Demo::check(manifest)
    }
}

/// The key of the seed 32 bytes of 7.
pub fn key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

pub fn manifest_of(payload: &[u8]) -> DemoManifest {
    DemoManifest {
        name: "demo".into(),
        len: payload.len() as u64,
        sha256: Sha256Hash(Sha256::digest(payload).into()),
    }
}

/// A package of `payload` signed with `key`.
pub fn package_signed_by(key: &SigningKey, payload: &[u8]) -> Package<Demo> {
    Package::sign(manifest_of(payload), payload.to_vec(), key)
}
