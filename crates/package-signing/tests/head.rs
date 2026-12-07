//! The signed head and the package, for any kind (a stand-in kind here).

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use std::io::{self, Read};

use package_signing::{
    FormatError, Package, PayloadReadError, ReadError, SignatureError, SignedManifest, SigningKey,
    StreamError, TrustedKeys,
};
use protocol::RefusedReason;

mod demo;

use demo::{Demo, Other, key, manifest_of, package_signed_by};

fn package(payload: &[u8]) -> Package<Demo> {
    package_signed_by(&key(), payload)
}

fn file(package: &Package<Demo>) -> Vec<u8> {
    let mut bytes = Vec::new();
    package.write_to(&mut bytes).unwrap();
    bytes
}

#[test]
fn a_package_file_reads_back_as_written() {
    let package = package(b"a payload");

    assert_eq!(
        Package::<Demo>::read_from(&file(&package)[..]).unwrap(),
        package
    );
}

#[test]
fn a_head_reads_back_as_written_and_is_the_file_before_the_payload() {
    let package = package(b"a payload");
    let head = package.signed_manifest().to_bytes();

    assert_eq!(head, file(&package)[..head.len()]);
    assert_eq!(
        SignedManifest::<Demo>::from_bytes(&head).as_ref(),
        Ok(package.signed_manifest())
    );
}

#[test]
fn reading_the_head_off_a_file_leaves_the_payload() {
    let bytes = file(&package(b"a payload"));
    let mut reader = &bytes[..];

    let signed = SignedManifest::<Demo>::read_from(&mut reader).unwrap();

    assert_eq!(signed.manifest().name, "demo");
    assert_eq!(reader, b"a payload");
}

#[test]
fn a_head_cut_anywhere_is_truncated() {
    let head = package(b"a payload").signed_manifest().to_bytes();

    for len in 0..head.len() {
        assert_eq!(
            SignedManifest::<Demo>::from_bytes(&head[..len]).err(),
            Some(FormatError::Truncated),
            "cut at {len}"
        );
        let error = Package::<Demo>::read_from(&head[..len]).unwrap_err();
        assert!(
            matches!(error, ReadError::Format(FormatError::Truncated)),
            "cut at {len}: {error:?}"
        );
    }
}

#[test]
fn a_head_of_another_kind_is_not_a_package() {
    let head = package(b"a payload").signed_manifest().to_bytes();

    assert_eq!(
        SignedManifest::<Other>::from_bytes(&head).err(),
        Some(FormatError::NotAPackage)
    );
}

#[test]
fn a_later_layout_is_named_as_such() {
    let mut head = package(b"a payload").signed_manifest().to_bytes();
    head[6] = 2;

    assert_eq!(
        SignedManifest::<Demo>::from_bytes(&head).err(),
        Some(FormatError::UnsupportedLayout { layout: 2 })
    );
}

#[test]
fn a_manifest_over_the_cap_or_bytes_after_the_head_are_malformed() {
    let package = package(b"a payload");
    let mut head = package.signed_manifest().to_bytes();
    head[7..11].copy_from_slice(&65_u32.to_le_bytes());

    assert_eq!(
        SignedManifest::<Demo>::from_bytes(&head).err(),
        Some(FormatError::Malformed)
    );
    assert_eq!(
        SignedManifest::<Demo>::from_bytes(&file(&package)).err(),
        Some(FormatError::Malformed)
    );
}

#[test]
fn a_head_verifies_against_the_key_that_signed_it_only() {
    let signed = package(b"a payload").signed_manifest().clone();
    let foreign = SigningKey::from_bytes(&[9; 32]);

    assert_eq!(
        signed
            .verify(&TrustedKeys::from_keys([key().verifying_key()]))
            .map(|manifest| manifest.name.as_str()),
        Ok("demo")
    );
    assert_eq!(
        signed
            .verify(&TrustedKeys::from_keys([foreign.verifying_key()]))
            .err(),
        Some(SignatureError::UntrustedKey)
    );
    assert_eq!(
        signed.verify(&TrustedKeys::none()).err(),
        Some(SignatureError::NoTrustedKeys)
    );
    assert_eq!(signed.signer(), key().verifying_key().as_bytes());
}

#[test]
fn an_edited_manifest_has_a_bad_signature() {
    let mut head = package(b"a payload").signed_manifest().to_bytes();
    // After magic (7), manifest length (4) and the name's length (1): the
    // name's first byte.
    head[12] = b'D';
    let edited = SignedManifest::<Demo>::from_bytes(&head).unwrap();
    assert_eq!(edited.manifest().name, "Demo");

    assert_eq!(
        edited
            .verify(&TrustedKeys::from_keys([key().verifying_key()]))
            .err(),
        Some(SignatureError::BadSignature)
    );
}

#[test]
fn a_package_checks_its_payload_with_its_kinds_check() {
    let intact = package(b"a payload");
    let damaged = Package::<Demo>::sign(manifest_of(b"a payload"), b"a paylode".to_vec(), &key());

    assert_eq!(intact.check_payload(), Ok(()));
    assert_eq!(damaged.check_payload(), Err(StreamError::HashMismatch));
}

/// A reader that hands out at most `step` bytes at a time.
struct Trickle<'a> {
    bytes: &'a [u8],
    step: usize,
}

impl Read for Trickle<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let len = buffer.len().min(self.step).min(self.bytes.len());
        buffer[..len].copy_from_slice(&self.bytes[..len]);
        self.bytes = &self.bytes[len..];
        Ok(len)
    }
}

#[test]
fn a_payload_streamed_from_a_reader_is_checked_as_a_whole_one_is() {
    let payload = b"a payload of a few hundred kilobytes ".repeat(10_000);
    let signed = package(&payload).signed_manifest().clone();

    for step in [1, 1000, 64 * 1024, usize::MAX] {
        let reader = Trickle {
            bytes: &payload,
            step,
        };
        assert!(signed.check_payload_from(reader).is_ok(), "step {step}");
    }

    let short = &payload[..payload.len() - 1];
    assert!(matches!(
        signed.check_payload_from(short),
        Err(PayloadReadError::Payload(StreamError::Length { .. }))
    ));
    let long = [payload.as_slice(), b"!"].concat();
    assert!(matches!(
        signed.check_payload_from(long.as_slice()),
        Err(PayloadReadError::Payload(StreamError::Length { .. }))
    ));
}

/// A reader that fails.
struct Broken;

impl Read for Broken {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other("the disk is gone"))
    }
}

#[test]
fn a_reader_that_fails_is_an_io_error_not_a_damaged_payload() {
    let signed = package(b"a payload").signed_manifest().clone();

    assert!(matches!(
        signed.check_payload_from(Broken),
        Err(PayloadReadError::Io(_))
    ));
}

#[test]
fn refusals_map_to_the_reasons_the_update_channel_reports() {
    assert_eq!(
        RefusedReason::from(SignatureError::NoTrustedKeys),
        RefusedReason::UntrustedKey
    );
    assert_eq!(
        RefusedReason::from(SignatureError::UntrustedKey),
        RefusedReason::UntrustedKey
    );
    assert_eq!(
        RefusedReason::from(SignatureError::BadSignature),
        RefusedReason::BadSignature
    );
    assert_eq!(
        RefusedReason::from(StreamError::HashMismatch),
        RefusedReason::Damaged
    );
    assert_eq!(
        RefusedReason::from(StreamError::Length {
            expected: 2,
            received: 1
        }),
        RefusedReason::Damaged
    );
}
