//! The Device daemon's check of an App update package: the signature at
//! Begin, before any payload bytes, then length and hash at End.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use app_package::{
    AppInfo, MAX_PAYLOAD_LEN, Manifest, Package, SignedManifest, SigningKey, TrustedKeys, Verifier,
    VerifyError,
};
use protocol::local::LocalProtocolVersion;
use protocol::{Sha256Hash, SoftwareVersion};

fn dev_key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

fn info() -> AppInfo {
    AppInfo {
        version: SoftwareVersion::new(0, 3, 0),
        target: "aarch64-unknown-linux-musl".into(),
        local_protocol: LocalProtocolVersion(4),
    }
}

fn payload() -> Vec<u8> {
    b"\x7fELF a stand-in Device app ".repeat(10_000)
}

/// Feeds the payload in chunks the way the transfer does (at most 64 KiB).
fn feed(verifier: &mut Verifier, payload: &[u8]) {
    for chunk in payload.chunks(64 * 1024) {
        verifier.update(chunk).unwrap();
    }
}

/// Begins the check of `package` with `key` trusted.
fn begin_trusting(key: &SigningKey, package: &Package) -> Result<Verifier, VerifyError> {
    let trusted = TrustedKeys::from_keys([key.verifying_key()]);
    Verifier::begin(package.signed_manifest(), &trusted)
}

#[test]
fn a_package_signed_with_a_trusted_key_verifies() {
    let key = dev_key();
    let mut file = Vec::new();
    Package::build(payload(), info(), &key)
        .write_to(&mut file)
        .unwrap();

    let package = Package::read_from(&file[..]).unwrap();
    let mut verifier = begin_trusting(&key, &package).unwrap();
    feed(&mut verifier, package.payload());
    let manifest = verifier.finish().unwrap();

    assert_eq!(manifest.version, SoftwareVersion::new(0, 3, 0));
    assert_eq!(manifest.target, "aarch64-unknown-linux-musl");
    assert_eq!(manifest.local_protocol, LocalProtocolVersion(4));
    assert_eq!(manifest.payload_len, 270_000);
}

#[test]
fn a_flipped_payload_byte_is_a_hash_mismatch() {
    let key = dev_key();
    let package = Package::build(payload(), info(), &key);
    let mut altered = package.payload().to_vec();
    altered[1234] ^= 0x01;

    let mut verifier = begin_trusting(&key, &package).unwrap();
    feed(&mut verifier, &altered);

    assert_eq!(verifier.finish(), Err(VerifyError::HashMismatch));
}

#[test]
fn a_payload_that_ends_early_is_refused_at_end() {
    let key = dev_key();
    let package = Package::build(payload(), info(), &key);
    let short = &package.payload()[..package.payload().len() - 1];

    let mut verifier = begin_trusting(&key, &package).unwrap();
    feed(&mut verifier, short);

    assert_eq!(
        verifier.finish(),
        Err(VerifyError::Length {
            expected: 270_000,
            received: 269_999,
        })
    );
}

#[test]
fn a_payload_longer_than_announced_is_refused_as_it_arrives() {
    let key = dev_key();
    let package = Package::build(payload(), info(), &key);

    let mut verifier = begin_trusting(&key, &package).unwrap();
    feed(&mut verifier, package.payload());

    assert_eq!(
        verifier.update(b"!"),
        Err(VerifyError::Length {
            expected: 270_000,
            received: 270_001,
        })
    );
}

#[test]
fn an_edited_manifest_has_a_bad_signature() {
    let key = dev_key();
    let package = Package::build(payload(), info(), &key);
    let mut head = package.signed_manifest().to_bytes();
    // After magic (8) and manifest length (4): the version's major, minor
    // and patch, one byte each. Turn 0.3.0 into 0.9.0.
    head[13] = 9;
    let edited = SignedManifest::from_bytes(&head).unwrap();
    assert_eq!(edited.manifest().version, SoftwareVersion::new(0, 9, 0));

    let trusted = TrustedKeys::from_keys([key.verifying_key()]);

    assert_eq!(
        Verifier::begin(&edited, &trusted).err(),
        Some(VerifyError::BadSignature)
    );
}

#[test]
fn a_package_signed_with_a_foreign_key_is_untrusted() {
    let package = Package::build(payload(), info(), &SigningKey::from_bytes(&[9; 32]));

    assert_eq!(
        begin_trusting(&dev_key(), &package).err(),
        Some(VerifyError::UntrustedKey)
    );
}

#[test]
fn a_payload_over_the_cap_is_refused_at_begin() {
    let key = dev_key();
    let manifest = Manifest {
        version: SoftwareVersion::new(0, 3, 0),
        target: "aarch64-unknown-linux-musl".into(),
        payload_len: MAX_PAYLOAD_LEN + 1,
        payload_sha256: Sha256Hash([0; 32]),
        local_protocol: LocalProtocolVersion(4),
    };
    let signed = SignedManifest::sign(manifest, &key);
    let trusted = TrustedKeys::from_keys([key.verifying_key()]);

    assert_eq!(MAX_PAYLOAD_LEN, 64 * 1024 * 1024);
    assert_eq!(
        Verifier::begin(&signed, &trusted).err(),
        Some(VerifyError::TooLarge {
            payload_len: 64 * 1024 * 1024 + 1,
        })
    );
}

#[test]
fn without_trusted_keys_every_package_is_refused() {
    let package = Package::build(payload(), info(), &dev_key());

    assert_eq!(
        Verifier::begin(package.signed_manifest(), &TrustedKeys::none()).err(),
        Some(VerifyError::NoTrustedKeys)
    );
}
