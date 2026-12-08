//! The packer binary: `app-package keygen` and `app-package pack`.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use app_package::{Package, TrustedKeys, Verifier};
use protocol::SoftwareVersion;
use protocol::local::LOCAL_PROTOCOL_VERSION;

fn packer(args: &[&str], dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_app-package"))
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

#[test]
fn keygen_then_pack_gives_a_package_the_new_key_verifies() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("device-app"), b"\x7fELF stand-in").unwrap();

    let keygen = packer(&["keygen", "device-update"], dir.path());
    assert!(keygen.status.success(), "{keygen:?}");
    let pack = packer(
        &[
            "pack",
            "--key",
            "device-update.key",
            "--version",
            "0.3.0",
            "device-app",
            "-o",
            "device-app.ttapp",
        ],
        dir.path(),
    );
    assert!(pack.status.success(), "{pack:?}");

    let package =
        Package::read_from(fs::File::open(dir.path().join("device-app.ttapp")).unwrap()).unwrap();
    let trusted = TrustedKeys::load(dir.path()).unwrap();
    let manifest = Verifier::verify(&package, &trusted).unwrap();
    assert_eq!(manifest.version, SoftwareVersion::new(0, 3, 0));
    assert_eq!(manifest.local_protocol, LOCAL_PROTOCOL_VERSION);
    assert_eq!(manifest.target, "aarch64-unknown-linux-musl");
    assert_eq!(package.payload(), b"\x7fELF stand-in");
}

#[test]
fn pack_refuses_a_file_that_is_not_an_elf_binary() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("notes.txt"), b"hello").unwrap();
    assert!(
        packer(&["keygen", "device-update"], dir.path())
            .status
            .success()
    );

    let pack = packer(
        &[
            "pack",
            "--key",
            "device-update.key",
            "--version",
            "0.3.0",
            "--local-protocol",
            "4",
            "notes.txt",
            "-o",
            "out.ttapp",
        ],
        dir.path(),
    );

    assert!(!pack.status.success());
    assert!(
        String::from_utf8_lossy(&pack.stderr).contains("ELF"),
        "{pack:?}"
    );
    assert!(!dir.path().join("out.ttapp").exists());
}

#[test]
fn pack_refuses_a_version_that_is_not_major_minor_patch() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("device-app"), b"ELF stand-in").unwrap();
    assert!(
        packer(&["keygen", "device-update"], dir.path())
            .status
            .success()
    );

    for version in ["v0.3.0", "0.3.0-rc.1"] {
        let pack = packer(
            &[
                "pack",
                "--key",
                "device-update.key",
                "--version",
                version,
                "device-app",
                "-o",
                "out.ttapp",
            ],
            dir.path(),
        );

        assert!(!pack.status.success(), "{version}");
        assert!(!dir.path().join("out.ttapp").exists(), "{version}");
    }
}

/// A folder with a fresh key pair `<stem>.key`/`.pub` and a Device app
/// package `device-app.ttapp` signed with the key `signer`.
fn packed_with(dir: &Path, signer: &str) {
    fs::write(dir.join("device-app"), b"\x7fELF stand-in").unwrap();
    assert!(packer(&["keygen", signer], dir).status.success());
    let pack = packer(
        &[
            "pack",
            "--key",
            &format!("{signer}.key"),
            "--version",
            "0.3.0",
            "device-app",
            "-o",
            "device-app.ttapp",
        ],
        dir,
    );
    assert!(pack.status.success(), "{pack:?}");
}

#[test]
fn verify_passes_a_package_the_key_signed() {
    let dir = tempfile::tempdir().unwrap();
    packed_with(dir.path(), "release");

    let verify = packer(
        &["verify", "--key", "release.pub", "device-app.ttapp"],
        dir.path(),
    );

    assert!(verify.status.success(), "{verify:?}");
    assert!(
        String::from_utf8_lossy(&verify.stdout).contains("0.3.0"),
        "{verify:?}"
    );
}

#[test]
fn verify_fails_for_a_package_another_key_signed() {
    let dir = tempfile::tempdir().unwrap();
    packed_with(dir.path(), "other");
    assert!(packer(&["keygen", "release"], dir.path()).status.success());

    let verify = packer(
        &["verify", "--key", "release.pub", "device-app.ttapp"],
        dir.path(),
    );

    assert!(!verify.status.success(), "{verify:?}");
}

#[test]
fn verify_fails_without_the_key_file() {
    let dir = tempfile::tempdir().unwrap();
    packed_with(dir.path(), "release");

    let verify = packer(
        &["verify", "--key", "missing.pub", "device-app.ttapp"],
        dir.path(),
    );

    assert!(!verify.status.success(), "{verify:?}");
    assert!(
        String::from_utf8_lossy(&verify.stderr).contains("missing.pub"),
        "{verify:?}"
    );
}

/// Runs the packer with `stdin` as its standard input.
fn packer_with_stdin(args: &[&str], dir: &Path, stdin: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_app-package"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin).unwrap();
    child.wait_with_output().unwrap()
}

/// The release workflow pipes the secret key in, so it never lands in a file.
#[test]
fn pack_reads_the_secret_key_from_standard_input_with_key_dash() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("device-app"), b"\x7fELF stand-in").unwrap();
    assert!(packer(&["keygen", "release"], dir.path()).status.success());
    let key = fs::read(dir.path().join("release.key")).unwrap();
    fs::remove_file(dir.path().join("release.key")).unwrap();

    let pack = packer_with_stdin(
        &[
            "pack",
            "--key",
            "-",
            "--version",
            "0.3.0",
            "device-app",
            "-o",
            "device-app.ttapp",
        ],
        dir.path(),
        &key,
    );
    assert!(pack.status.success(), "{pack:?}");

    let verify = packer(
        &["verify", "--key", "release.pub", "device-app.ttapp"],
        dir.path(),
    );
    assert!(verify.status.success(), "{verify:?}");
}

#[test]
fn pack_refuses_standard_input_that_is_not_a_key() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("device-app"), b"\x7fELF stand-in").unwrap();

    let pack = packer_with_stdin(
        &[
            "pack",
            "--key",
            "-",
            "--version",
            "0.3.0",
            "device-app",
            "-o",
            "device-app.ttapp",
        ],
        dir.path(),
        b"",
    );

    assert!(!pack.status.success(), "{pack:?}");
    assert!(
        String::from_utf8_lossy(&pack.stderr).contains("standard input"),
        "{pack:?}"
    );
    assert!(!dir.path().join("device-app.ttapp").exists());
}
