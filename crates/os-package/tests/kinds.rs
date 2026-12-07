//! An App package and an OS package are told apart by their magic, before
//! anything else is read: a head sent under the wrong Begin fails its check
//! (ADR-0009). One Device update key signs both.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use app_package::{AppInfo, Package};
use os_package::{
    FormatError, OsPackage, OsVerifier, PackageError, PartitionSizes, SignedOsManifest, SigningKey,
    TrustedKeys, read_signing_key, write_key_pair,
};
use protocol::SoftwareVersion;
use protocol::local::LocalProtocolVersion;

fn key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

fn app_package_signed_by(key: &SigningKey) -> Package {
    let info = AppInfo {
        version: SoftwareVersion::new(0, 4, 0),
        target: "aarch64-unknown-linux-musl".into(),
        local_protocol: LocalProtocolVersion(1),
    };
    app_package::build(b"\x7fELF".to_vec(), info, key)
}

fn os_package_signed_by(key: &SigningKey) -> OsPackage {
    os_package::build(SoftwareVersion::new(0, 4, 0), b"boot", b"root", key).unwrap()
}

#[test]
fn an_app_head_where_an_os_head_is_expected_fails_on_its_magic() {
    let head = app_package_signed_by(&key()).signed_manifest().to_bytes();

    assert_eq!(
        SignedOsManifest::from_bytes(&head).err(),
        Some(FormatError::NotAPackage)
    );
}

#[test]
fn an_app_package_file_is_not_read_as_an_os_package() {
    let mut file = Vec::new();
    app_package_signed_by(&key()).write_to(&mut file).unwrap();

    let error = OsPackage::read_from(&file[..]).unwrap_err();

    assert!(
        matches!(error, PackageError::Format(FormatError::NotAPackage)),
        "{error:?}"
    );
}

#[test]
fn an_os_head_where_an_app_head_is_expected_fails_on_its_magic() {
    let head = os_package_signed_by(&key()).signed_manifest().to_bytes();

    assert_eq!(
        app_package::SignedManifest::from_bytes(&head).err(),
        Some(app_package::FormatError::NotAPackage)
    );
}

/// A key pair as the packers write it, its public half in a folder as the
/// Device holds its update keys: packages of both kinds signed with the
/// secret half pass their Device's check.
#[test]
fn one_device_update_key_signs_both_kinds() {
    let folder = tempfile::tempdir().unwrap();
    write_key_pair(&folder.path().join("device-update")).unwrap();
    let key = read_signing_key(&folder.path().join("device-update.key")).unwrap();
    let trusted = TrustedKeys::load(folder.path()).unwrap();
    let os = os_package_signed_by(&key);
    let app = app_package_signed_by(&key);

    let mut os_check =
        OsVerifier::begin(os.signed_manifest(), &trusted, PartitionSizes::DEVICE).unwrap();
    os_check.update(os.payload()).unwrap();
    let mut app_check = app_package::Verifier::begin(app.signed_manifest(), &trusted).unwrap();
    app_check.update(app.payload()).unwrap();

    assert!(os_check.finish().is_ok());
    assert!(app_check.finish().is_ok());
}
