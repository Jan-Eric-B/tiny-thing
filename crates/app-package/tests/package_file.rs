//! The package as a file: what the packer writes and the Tray app reads.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use app_package::{AppInfo, FormatError, Package, PackageError, SignedManifest, SigningKey};
use protocol::SoftwareVersion;
use protocol::local::LocalProtocolVersion;

fn package() -> Package {
    let info = AppInfo {
        version: SoftwareVersion::new(0, 3, 0),
        target: "aarch64-unknown-linux-musl".into(),
        local_protocol: LocalProtocolVersion(1),
    };
    app_package::build(b"abc".to_vec(), info, &SigningKey::from_bytes(&[7; 32]))
}

fn file(package: &Package) -> Vec<u8> {
    let mut bytes = Vec::new();
    package.write_to(&mut bytes).unwrap();
    bytes
}

fn hex(text: &str) -> Vec<u8> {
    let digits: Vec<u8> = text
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    digits
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

/// The head of `package()`: magic; manifest length 64; the manifest
/// (version 0.3.0; target, 26 bytes; payload length 3; SHA-256 of "abc";
/// local protocol 1); the public key of the seed 32 bytes of 7; the
/// signature.
///
/// Every Device daemon already out there reads only this layout, so a newer
/// Tray app must keep producing exactly these bytes for this input. Ed25519
/// signatures are deterministic, so the signature is pinned too. A change
/// here is a new layout: a new last byte of the magic, and Devices that
/// cannot read it until an OS update.
#[test]
fn the_head_layout_is_frozen() {
    let golden = hex("
        5454415050000001
        40000000
        000300
        1a 616172636836342d756e6b6e6f776e2d6c696e75782d6d75736c
        03
        ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
        01
        ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c
        296c18713e133b610ceaadf1cbd3c18d78f1dc0bded0db2726186110b9981ebb
        5b03c98c13fa65608f519adce6ebf0e5b0e428e0f4598accb286a37ecc4f5109
    ");

    assert_eq!(package().signed_manifest().to_bytes(), golden);
}

#[test]
fn a_package_file_starts_with_the_magic_bytes_and_ends_with_the_payload() {
    let bytes = file(&package());

    assert_eq!(&bytes[..8], b"TTAPP\0\0\x01");
    assert!(bytes.ends_with(b"abc"));
}

#[test]
fn the_manifest_records_the_payload_hash() {
    // SHA-256 of "abc", from FIPS 180-2 appendix B.1.
    let expected = hex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");

    assert_eq!(package().manifest().payload_sha256.0.to_vec(), expected);
    assert_eq!(package().manifest().payload_len, 3);
}

#[test]
fn a_package_file_reads_back_as_written() {
    let package = package();

    assert_eq!(Package::read_from(&file(&package)[..]).unwrap(), package);
}

#[test]
fn a_file_without_the_magic_bytes_is_not_a_package() {
    let error = Package::read_from(&b"\x7fELF\x02\x01\x01\0 a bare binary"[..]).unwrap_err();

    assert!(
        matches!(error, PackageError::Format(FormatError::NotAPackage)),
        "{error:?}"
    );
}

#[test]
fn a_later_layout_is_named_as_such() {
    let mut bytes = file(&package());
    bytes[7] = 2;

    let error = Package::read_from(&bytes[..]).unwrap_err();

    assert!(
        matches!(
            error,
            PackageError::Format(FormatError::UnsupportedLayout { layout: 2 })
        ),
        "{error:?}"
    );
}

#[test]
fn a_file_cut_inside_its_head_is_truncated() {
    let bytes = file(&package());

    // The payload is the last 3 bytes, the signature the 64 before them.
    let error = Package::read_from(&bytes[..bytes.len() - 3 - 1]).unwrap_err();

    assert!(
        matches!(error, PackageError::Format(FormatError::Truncated)),
        "{error:?}"
    );
}

#[test]
fn a_head_announcing_a_huge_manifest_is_malformed() {
    let mut head = package().signed_manifest().to_bytes();
    head[8..12].copy_from_slice(&u32::MAX.to_le_bytes());

    assert_eq!(
        SignedManifest::from_bytes(&head).err(),
        Some(FormatError::Malformed)
    );
}

#[test]
fn the_head_is_the_file_before_the_payload_and_reads_back_as_the_signed_manifest() {
    let package = package();
    let bytes = file(&package);
    let head = package.signed_manifest().to_bytes();

    assert_eq!(head, &bytes[..bytes.len() - 3]);
    assert_eq!(
        SignedManifest::from_bytes(&head).as_ref(),
        Ok(package.signed_manifest())
    );
}

#[test]
fn a_head_with_payload_bytes_after_it_is_malformed() {
    let bytes = file(&package());

    assert_eq!(
        SignedManifest::from_bytes(&bytes).err(),
        Some(FormatError::Malformed)
    );
}
