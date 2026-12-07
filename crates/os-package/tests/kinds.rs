//! An App package and an OS package are told apart by their magic, before
//! anything else is read: a head sent under the wrong Begin fails its check
//! (ADR-0009).

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use app_package::{AppInfo, Package};
use os_package::{
    FormatError, OsPackage, OsVerifier, PackageError, PartitionSizes, SignedOsManifest, SigningKey,
    TrustedKeys,
};
use protocol::SoftwareVersion;
use protocol::local::LocalProtocolVersion;

fn key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

fn app_package() -> Package {
    let info = AppInfo {
        version: SoftwareVersion::new(0, 4, 0),
        target: "aarch64-unknown-linux-musl".into(),
        local_protocol: LocalProtocolVersion(1),
    };
    Package::build(b"\x7fELF".to_vec(), info, &key())
}

fn os_package() -> OsPackage {
    OsPackage::build(SoftwareVersion::new(0, 4, 0), b"boot", b"root", &key()).unwrap()
}

#[test]
fn an_app_head_where_an_os_head_is_expected_fails_on_its_magic() {
    let head = app_package().signed_manifest().to_bytes();

    assert_eq!(
        SignedOsManifest::from_bytes(&head).err(),
        Some(FormatError::NotAPackage)
    );
}

#[test]
fn an_app_package_file_is_not_read_as_an_os_package() {
    let mut file = Vec::new();
    app_package().write_to(&mut file).unwrap();

    let error = OsPackage::read_from(&file[..]).unwrap_err();

    assert!(
        matches!(error, PackageError::Format(FormatError::NotAPackage)),
        "{error:?}"
    );
}

#[test]
fn an_os_head_where_an_app_head_is_expected_fails_on_its_magic() {
    let head = os_package().signed_manifest().to_bytes();

    assert_eq!(
        app_package::SignedManifest::from_bytes(&head).err(),
        Some(app_package::FormatError::NotAPackage)
    );
}

#[test]
fn the_same_key_signs_both_kinds() {
    let trusted = TrustedKeys::from_keys([key().verifying_key()]);
    let sizes = PartitionSizes {
        boot: 1 << 20,
        root: 1 << 20,
    };

    assert!(OsVerifier::begin(os_package().signed_manifest(), &trusted, sizes).is_ok());
    assert!(app_package::Verifier::begin(app_package().signed_manifest(), &trusted).is_ok());
}
