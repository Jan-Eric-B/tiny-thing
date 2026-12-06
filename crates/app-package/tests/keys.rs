//! App update keys as files: the pair the packer makes, and the folder of
//! public keys a Device trusts.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use app_package::{
    AppInfo, DEV_PUBLIC_KEY, KeyError, Package, SigningKey, TrustedKeys, Verifier, VerifyError,
    read_signing_key, read_verifying_key, write_key_pair,
};
use protocol::SoftwareVersion;
use protocol::local::LocalProtocolVersion;

fn info() -> AppInfo {
    AppInfo {
        version: SoftwareVersion::new(0, 3, 0),
        target: "aarch64-unknown-linux-musl".into(),
        local_protocol: LocalProtocolVersion(4),
    }
}

fn verify(package: &Package, trusted: &TrustedKeys) -> Result<(), VerifyError> {
    let mut verifier = Verifier::begin(package.signed_manifest(), trusted)?;
    verifier.update(package.payload())?;
    verifier.finish().map(|_| ())
}

#[test]
fn a_new_key_pair_signs_packages_its_public_key_folder_trusts() {
    let folder = tempfile::tempdir().unwrap();
    write_key_pair(&folder.path().join("app-update")).unwrap();

    let key = read_signing_key(&folder.path().join("app-update.key")).unwrap();
    let package = Package::build(b"\x7fELF".to_vec(), info(), &key);
    let trusted = TrustedKeys::load(folder.path()).unwrap();

    assert_eq!(verify(&package, &trusted), Ok(()));
}

#[test]
fn a_key_pair_is_never_written_over_an_existing_one() {
    let folder = tempfile::tempdir().unwrap();
    let stem = folder.path().join("app-update");
    write_key_pair(&stem).unwrap();
    let first = fs::read(folder.path().join("app-update.key")).unwrap();

    assert!(write_key_pair(&stem).is_err());
    assert_eq!(
        fs::read(folder.path().join("app-update.key")).unwrap(),
        first
    );
}

#[test]
fn a_public_key_file_is_one_line_of_hex() {
    let folder = tempfile::tempdir().unwrap();
    // The public key of the secret key 32 bytes of 7.
    let public = SigningKey::from_bytes(&[7; 32]).verifying_key();
    let hex: String = public
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    fs::write(folder.path().join("release.pub"), format!("{hex}\n")).unwrap();
    fs::write(folder.path().join("README.txt"), "not a key").unwrap();

    let package = Package::build(
        b"\x7fELF".to_vec(),
        info(),
        &SigningKey::from_bytes(&[7; 32]),
    );
    let trusted = TrustedKeys::load(folder.path()).unwrap();

    assert_eq!(verify(&package, &trusted), Ok(()));
}

#[test]
fn a_missing_key_folder_trusts_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let package = Package::build(
        b"\x7fELF".to_vec(),
        info(),
        &SigningKey::from_bytes(&[7; 32]),
    );

    let trusted = TrustedKeys::load(&folder.path().join("update-keys")).unwrap();

    assert_eq!(verify(&package, &trusted), Err(VerifyError::NoTrustedKeys));
}

#[test]
fn a_broken_public_key_file_is_an_error_naming_it() {
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("broken.pub"), "not hex at all\n").unwrap();

    let error = TrustedKeys::load(folder.path()).unwrap_err();

    assert!(matches!(error, KeyError::Invalid { .. }), "{error:?}");
    assert!(error.to_string().contains("broken.pub"), "{error}");
}

#[test]
fn the_committed_dev_key_pair_belongs_together() {
    let dev = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../keys/dev");

    let key = read_signing_key(&dev.join("app-update.key")).unwrap();
    let package = Package::build(b"\x7fELF".to_vec(), info(), &key);
    let trusted = TrustedKeys::load(&dev).unwrap();

    assert_eq!(verify(&package, &trusted), Ok(()));
}

#[test]
fn the_dev_public_key_constant_is_the_committed_one() {
    let dev = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../keys/dev");

    let public = read_verifying_key(&dev.join("app-update.pub")).unwrap();

    assert_eq!(public.as_bytes(), &DEV_PUBLIC_KEY);
}
