//! The Device daemon's check of an App update package: the signature at
//! Begin, before any payload bytes, then length and hash at End.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use app_package::{
    AppInfo, MAX_PAYLOAD_LEN, Manifest, Package, SignatureError, SignedManifest, SigningKey,
    StreamError, TrustedKeys, Verifier, VerifyError,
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
    app_package::build(payload(), info(), &key)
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
    let package = app_package::build(payload(), info(), &key);
    let mut altered = package.payload().to_vec();
    altered[1234] ^= 0x01;

    let mut verifier = begin_trusting(&key, &package).unwrap();
    feed(&mut verifier, &altered);

    assert_eq!(
        verifier.finish(),
        Err(VerifyError::Stream(StreamError::HashMismatch))
    );
}

#[test]
fn a_payload_that_ends_early_is_refused_at_end() {
    let key = dev_key();
    let package = app_package::build(payload(), info(), &key);
    let short = &package.payload()[..package.payload().len() - 1];

    let mut verifier = begin_trusting(&key, &package).unwrap();
    feed(&mut verifier, short);

    assert_eq!(
        verifier.finish(),
        Err(VerifyError::Stream(StreamError::Length {
            expected: 270_000,
            received: 269_999,
        }))
    );
}

#[test]
fn a_payload_longer_than_announced_is_refused_as_it_arrives() {
    let key = dev_key();
    let package = app_package::build(payload(), info(), &key);

    let mut verifier = begin_trusting(&key, &package).unwrap();
    feed(&mut verifier, package.payload());

    assert_eq!(
        verifier.update(b"!"),
        Err(VerifyError::Stream(StreamError::Length {
            expected: 270_000,
            received: 270_001,
        }))
    );
}

#[test]
fn an_edited_manifest_has_a_bad_signature() {
    let key = dev_key();
    let package = app_package::build(payload(), info(), &key);
    let mut head = package.signed_manifest().to_bytes();
    // After magic (8) and manifest length (4): the version's major, minor
    // and patch, one byte each. Turn 0.3.0 into 0.9.0.
    head[13] = 9;
    let edited = SignedManifest::from_bytes(&head).unwrap();
    assert_eq!(edited.manifest().version, SoftwareVersion::new(0, 9, 0));

    let trusted = TrustedKeys::from_keys([key.verifying_key()]);

    assert_eq!(
        Verifier::begin(&edited, &trusted).err(),
        Some(VerifyError::Signature(SignatureError::BadSignature))
    );
}

#[test]
fn a_package_signed_with_a_foreign_key_is_untrusted() {
    let package = app_package::build(payload(), info(), &SigningKey::from_bytes(&[9; 32]));

    assert_eq!(
        begin_trusting(&dev_key(), &package).err(),
        Some(VerifyError::Signature(SignatureError::UntrustedKey))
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
    let package = app_package::build(payload(), info(), &dev_key());

    assert_eq!(
        Verifier::begin(package.signed_manifest(), &TrustedKeys::none()).err(),
        Some(VerifyError::Signature(SignatureError::NoTrustedKeys))
    );
}

/// A package whose signed manifest announces `payload_len` bytes and whose
/// file carries `payload`.
fn package_announcing(payload_len: u64, payload: &[u8]) -> Package {
    let manifest = Manifest {
        version: SoftwareVersion::new(0, 3, 0),
        target: "aarch64-unknown-linux-musl".into(),
        payload_len,
        payload_sha256: Sha256Hash([0; 32]),
        local_protocol: LocalProtocolVersion(4),
    };
    let mut file = SignedManifest::sign(manifest, &dev_key()).to_bytes();
    file.extend_from_slice(payload);
    Package::read_from(file.as_slice()).unwrap()
}

/// `Package::check_payload` (what a sender checks before it sends) gives the
/// error a Device gives for the same package, whatever is wrong with it.
#[test]
fn a_sender_checks_the_payload_as_a_device_does() {
    let intact = app_package::build(payload(), info(), &dev_key());
    let mut flipped = payload();
    flipped[0] ^= 1;
    let mut damaged = app_package::build(payload(), info(), &dev_key())
        .payload()
        .to_vec();
    damaged.truncate(damaged.len() - 1);
    let packages = [
        intact,
        // The manifest names a hash of other bytes.
        package_announcing(flipped.len() as u64, &flipped),
        // Oversized manifest, short payload: too large, found at Begin.
        package_announcing(MAX_PAYLOAD_LEN + 1, b"short"),
        // The manifest says more than the file carries.
        package_announcing(damaged.len() as u64 + 1, &damaged),
        // The file carries more than the manifest says.
        package_announcing(10, &payload()),
    ];
    for package in packages {
        let device = begin_trusting(&dev_key(), &package).and_then(|mut verifier| {
            verifier.update(package.payload())?;
            verifier.finish().map(drop)
        });
        let device = device.map_err(|error| std::mem::discriminant(&error));
        let sender = package
            .check_payload()
            .map_err(|error| std::mem::discriminant(&error));
        assert_eq!(sender, device, "{:?}", package.manifest());
    }
}
