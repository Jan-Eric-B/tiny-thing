//! Device update keys as files: the pair the packers make, and the folder of
//! public keys a Device trusts.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};

use package_signing::{
    DEV_PUBLIC_KEY, KeyError, SignatureError, SigningKey, TrustedKeys, read_signing_key,
    read_verifying_key, write_key_pair,
};

mod demo;

use demo::package_signed_by;

/// Whether `trusted` takes a head signed with `key`.
fn verify(key: &SigningKey, trusted: &TrustedKeys) -> Result<(), SignatureError> {
    package_signed_by(key, b"a payload")
        .signed_manifest()
        .verify(trusted)
        .map(drop)
}

#[test]
fn a_new_key_pair_signs_packages_its_public_key_folder_trusts() {
    let folder = tempfile::tempdir().unwrap();
    write_key_pair(&folder.path().join("device-update")).unwrap();

    let key = read_signing_key(&folder.path().join("device-update.key")).unwrap();
    let trusted = TrustedKeys::load(folder.path()).unwrap();

    assert_eq!(verify(&key, &trusted), Ok(()));
}

#[test]
fn a_key_pair_is_never_written_over_an_existing_one() {
    let folder = tempfile::tempdir().unwrap();
    let stem = folder.path().join("device-update");
    write_key_pair(&stem).unwrap();
    let first = fs::read(folder.path().join("device-update.key")).unwrap();

    assert!(write_key_pair(&stem).is_err());
    assert_eq!(
        fs::read(folder.path().join("device-update.key")).unwrap(),
        first
    );
}

#[test]
fn a_public_key_file_is_one_line_of_hex() {
    let folder = tempfile::tempdir().unwrap();
    // The public key of the secret key 32 bytes of 7.
    let key = SigningKey::from_bytes(&[7; 32]);
    let hex: String = key
        .verifying_key()
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    fs::write(folder.path().join("release.pub"), format!("{hex}\n")).unwrap();
    fs::write(folder.path().join("README.txt"), "not a key").unwrap();

    let trusted = TrustedKeys::load(folder.path()).unwrap();

    assert_eq!(trusted.len(), 1);
    assert_eq!(verify(&key, &trusted), Ok(()));
}

#[test]
fn a_missing_key_folder_trusts_nothing() {
    let folder = tempfile::tempdir().unwrap();

    let trusted = TrustedKeys::load(&folder.path().join("update-keys")).unwrap();

    assert_eq!(
        verify(&SigningKey::from_bytes(&[7; 32]), &trusted),
        Err(SignatureError::NoTrustedKeys)
    );
}

#[test]
fn a_broken_public_key_file_is_an_error_naming_it() {
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("broken.pub"), "not hex at all\n").unwrap();

    let error = TrustedKeys::load(folder.path()).unwrap_err();

    assert!(matches!(error, KeyError::Invalid { .. }), "{error:?}");
    assert!(error.to_string().contains("broken.pub"), "{error}");
}

fn dev_folder() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../keys/dev")
}

#[test]
fn the_committed_dev_key_pair_belongs_together() {
    let key = read_signing_key(&dev_folder().join("device-update.key")).unwrap();
    let trusted = TrustedKeys::load(&dev_folder()).unwrap();

    assert_eq!(verify(&key, &trusted), Ok(()));
}

#[test]
fn a_release_image_key_folder_refuses_a_package_signed_with_the_dev_key() {
    // The release image's folder: the release key alone, as device-update.pub.
    let folder = tempfile::tempdir().unwrap();
    write_key_pair(&folder.path().join("device-update")).unwrap();
    fs::remove_file(folder.path().join("device-update.key")).unwrap();
    let dev_key = read_signing_key(&dev_folder().join("device-update.key")).unwrap();

    let trusted = TrustedKeys::load(folder.path()).unwrap();

    assert_eq!(
        verify(&dev_key, &trusted),
        Err(SignatureError::UntrustedKey)
    );
}

#[test]
fn the_dev_public_key_constant_is_the_committed_one() {
    let public = read_verifying_key(&dev_folder().join("device-update.pub")).unwrap();

    assert_eq!(public.as_bytes(), &DEV_PUBLIC_KEY);
}
