//! What the signed Device update packages have in common, so that the App
//! package (`app-package`) and the OS package (`os-package`) are read,
//! signed and checked in one way.
//!
//! A package is a head, then a payload. The head is laid out the same for
//! every kind, all integers little-endian:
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
//! A kind of package is a [`Kind`]: its [`HeadFormat`], its manifest type
//! and its [`PayloadCheck`], the check of a payload against a manifest. The
//! rest is here and the same for every kind: the [`SignedManifest`] (the
//! head), the [`Package`] (head and payload as a file), the signature check
//! ([`SignedManifest::verify`]), the [`StreamCheck`] of a stretch of payload
//! against its length and hash, and the Device update keys as files.

pub use ed25519_dalek::{SigningKey, VerifyingKey};
pub use head::{FormatError, HeadFormat, Kind, ReadError, SignatureError, SignedManifest};
pub use keys::{
    KeyError, TrustedKeys, read_signing_key, read_signing_key_from, read_verifying_key,
    write_key_pair,
};
pub use package::{Package, PayloadCheck, PayloadError, PayloadReadError};
pub use stream::{StreamCheck, StreamError};

mod head;
mod keys;
mod package;
mod stream;

/// The public half of the dev Device update key,
/// `keys/dev/device-update.pub`: it signs App and OS packages alike. Only dev
/// images trust it; a release image must not (ticket 15).
pub const DEV_PUBLIC_KEY: [u8; 32] = [
    0xb7, 0xd1, 0x7e, 0x81, 0x84, 0xe9, 0x33, 0xf4, 0xe2, 0x07, 0xbb, 0x5d, 0x38, 0xb5, 0x63, 0x0b,
    0xc1, 0x1e, 0x2f, 0x63, 0x72, 0xdb, 0x42, 0xb9, 0xaa, 0x8b, 0x60, 0xae, 0xe1, 0x0c, 0xd2, 0x72,
];
