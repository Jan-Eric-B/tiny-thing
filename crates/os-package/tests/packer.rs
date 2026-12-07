//! The packer binary: `os-package pack`.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use os_package::{OsPackage, OsVerifier, PartitionSizes, TrustedKeys};
use protocol::SoftwareVersion;

fn packer(args: &[&str], dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_os-package"))
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

/// A folder with an update key (made as App update keys are: the same key
/// file signs both kinds), a boot image of 8 blocks that is a FAT image as
/// far as the packer can tell and has data in its first two, and a root
/// image that is a squashfs as far as it can tell.
fn folder() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    app_package::write_key_pair(&dir.path().join("app-update")).unwrap();
    let mut boot = vec![0; 8 * 4096];
    boot[510] = 0x55;
    boot[511] = 0xaa;
    boot[4096 + 9] = 1;
    fs::write(dir.path().join("boot.vfat"), boot).unwrap();
    fs::write(dir.path().join("root.squashfs"), b"hsqs a stand-in root").unwrap();
    dir
}

fn pack(dir: &Path, version: &str, boot: &str, root: &str) -> Output {
    packer(
        &[
            "pack",
            "--key",
            "app-update.key",
            "--version",
            version,
            "--boot",
            boot,
            "--root",
            root,
            "-o",
            "out.ttos",
        ],
        dir,
    )
}

#[test]
fn pack_gives_a_package_the_update_key_verifies() {
    let dir = folder();

    let pack = pack(dir.path(), "0.4.0", "boot.vfat", "root.squashfs");
    assert!(pack.status.success(), "{pack:?}");

    let package =
        OsPackage::read_from(fs::File::open(dir.path().join("out.ttos")).unwrap()).unwrap();
    let trusted = TrustedKeys::load(dir.path()).unwrap();
    let sizes = PartitionSizes {
        boot: 64 << 20,
        root: 516 << 20,
    };
    let mut verifier = OsVerifier::begin(package.signed_manifest(), &trusted, sizes).unwrap();
    verifier.update(package.payload()).unwrap();
    let manifest = verifier.finish().unwrap();
    assert_eq!(manifest.version, SoftwareVersion::new(0, 4, 0));
    assert_eq!(manifest.hardware, "superbird");
    // Trimmed after the second block.
    assert_eq!(manifest.boot.len, 2 * 4096);
    assert_eq!(manifest.root.len, 20);
    assert_eq!(package.root(), b"hsqs a stand-in root");
}

#[test]
fn pack_refuses_files_that_are_not_what_their_option_names() {
    let dir = folder();
    // Swapped, as a hurried hand does.
    let swapped = pack(dir.path(), "0.4.0", "root.squashfs", "boot.vfat");

    assert!(!swapped.status.success());
    assert!(
        String::from_utf8_lossy(&swapped.stderr).contains("FAT"),
        "{swapped:?}"
    );
    assert!(!dir.path().join("out.ttos").exists());

    fs::write(dir.path().join("not-root"), vec![0x55; 100]).unwrap();
    let not_root = pack(dir.path(), "0.4.0", "boot.vfat", "not-root");
    assert!(!not_root.status.success());
    assert!(
        String::from_utf8_lossy(&not_root.stderr).contains("squashfs"),
        "{not_root:?}"
    );
    assert!(!dir.path().join("out.ttos").exists());
}

#[test]
fn pack_refuses_a_version_that_is_not_major_minor_patch() {
    let dir = folder();

    for version in ["v0.4.0", "0.4.0-rc.1"] {
        let pack = pack(dir.path(), version, "boot.vfat", "root.squashfs");

        assert!(!pack.status.success(), "{version}");
        assert!(!dir.path().join("out.ttos").exists(), "{version}");
    }
}
