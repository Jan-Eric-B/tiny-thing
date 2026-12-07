//! The Device daemon's check of an OS package: the head at Begin, before any
//! payload bytes (signature, hardware, sizes against the partitions), then
//! each part as it arrives and the whole payload at End.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use os_package::{
    OsManifest, OsPackage, OsPart, OsVerifier, OsVerifyError, Part, PartitionSizes,
    SignedOsManifest, SigningKey, TrustedKeys,
};
use protocol::{Sha256Hash, SoftwareVersion};
use sha2::{Digest, Sha256};

const MIB: u64 = 1024 * 1024;

fn dev_key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

/// The partitions of a Slot: 64 MiB of boot, 516 MiB of root.
const SIZES: PartitionSizes = PartitionSizes {
    boot: 64 * MIB,
    root: 516 * MIB,
};

fn boot_image() -> Vec<u8> {
    // Three blocks of data and zeros after them, so it is trimmed.
    let mut image = b"a stand-in boot image ".repeat(600)[..3 * 4096].to_vec();
    image.resize(16 * 4096, 0);
    image
}

fn root_image() -> Vec<u8> {
    b"hsqs a stand-in root image ".repeat(1000)
}

fn package() -> OsPackage {
    OsPackage::build(
        SoftwareVersion::new(0, 4, 0),
        &boot_image(),
        &root_image(),
        &dev_key(),
    )
    .unwrap()
}

/// Feeds the payload in chunks the way the transfer does (at most 64 KiB),
/// up to the first refusal.
fn feed(verifier: &mut OsVerifier, payload: &[u8]) -> Result<(), OsVerifyError> {
    payload
        .chunks(64 * 1024)
        .try_for_each(|chunk| verifier.update(chunk))
}

fn begin_trusting(key: &SigningKey, package: &OsPackage) -> Result<OsVerifier, OsVerifyError> {
    let trusted = TrustedKeys::from_keys([key.verifying_key()]);
    OsVerifier::begin(package.signed_manifest(), &trusted, SIZES)
}

#[test]
fn a_package_signed_with_a_trusted_key_verifies() {
    let mut file = Vec::new();
    package().write_to(&mut file).unwrap();

    let package = OsPackage::read_from(&file[..]).unwrap();
    let mut verifier = begin_trusting(&dev_key(), &package).unwrap();
    feed(&mut verifier, package.payload()).unwrap();
    let manifest = verifier.finish().unwrap();

    assert_eq!(manifest.version, SoftwareVersion::new(0, 4, 0));
    assert_eq!(manifest.hardware, "superbird");
    assert_eq!(manifest.boot.len, 3 * 4096);
    assert_eq!(manifest.root.len, 27_000);
    assert_eq!(manifest.payload_len, 3 * 4096 + 27_000);
}

#[test]
fn chunks_of_any_size_verify_alike() {
    let package = package();
    for size in [1, 7, 4096, 3 * 4096, 3 * 4096 + 1, 1 << 20] {
        let mut verifier = begin_trusting(&dev_key(), &package).unwrap();
        for chunk in package.payload().chunks(size) {
            verifier.update(chunk).unwrap();
        }
        assert!(verifier.finish().is_ok(), "chunks of {size}");
    }
}

#[test]
fn a_flipped_boot_byte_is_a_hash_mismatch_of_the_boot_image() {
    let package = package();
    let mut altered = package.payload().to_vec();
    altered[1234] ^= 0x01;

    let mut verifier = begin_trusting(&dev_key(), &package).unwrap();

    assert_eq!(
        feed(&mut verifier, &altered),
        Err(OsVerifyError::PartHashMismatch { part: OsPart::Boot })
    );
}

/// The boot image is refused as soon as it has arrived whole, before a byte
/// of the root image: that one is not written to a partition for nothing.
#[test]
fn a_damaged_boot_image_is_refused_before_the_root_image_arrives() {
    let package = package();
    let mut boot = package.boot().to_vec();
    boot[0] ^= 1;

    let mut verifier = begin_trusting(&dev_key(), &package).unwrap();

    assert_eq!(
        verifier.update(&boot),
        Err(OsVerifyError::PartHashMismatch { part: OsPart::Boot })
    );
}

#[test]
fn a_flipped_root_byte_is_a_hash_mismatch_of_the_root_image() {
    let package = package();
    let mut altered = package.payload().to_vec();
    let last = altered.len() - 1;
    altered[last] ^= 0x01;

    let mut verifier = begin_trusting(&dev_key(), &package).unwrap();

    assert_eq!(
        feed(&mut verifier, &altered),
        Err(OsVerifyError::PartHashMismatch { part: OsPart::Root })
    );
}

#[test]
fn a_payload_that_ends_early_is_refused_at_end() {
    let package = package();
    let short = &package.payload()[..package.payload().len() - 1];

    let mut verifier = begin_trusting(&dev_key(), &package).unwrap();
    feed(&mut verifier, short).unwrap();

    assert_eq!(
        verifier.finish(),
        Err(OsVerifyError::Length {
            expected: 39_288,
            received: 39_287,
        })
    );
}

#[test]
fn a_payload_longer_than_announced_is_refused_as_it_arrives() {
    let package = package();
    let mut verifier = begin_trusting(&dev_key(), &package).unwrap();
    feed(&mut verifier, package.payload()).unwrap();

    assert_eq!(
        verifier.update(b"!"),
        Err(OsVerifyError::Length {
            expected: 39_288,
            received: 39_289,
        })
    );
}

#[test]
fn an_edited_manifest_has_a_bad_signature() {
    let package = package();
    let mut head = package.signed_manifest().to_bytes();
    // After magic (7) and manifest length (4): the version's major, minor
    // and patch, one byte each. Turn 0.4.0 into 0.9.0.
    head[12] = 9;
    let edited = SignedOsManifest::from_bytes(&head).unwrap();
    assert_eq!(edited.manifest().version, SoftwareVersion::new(0, 9, 0));
    let trusted = TrustedKeys::from_keys([dev_key().verifying_key()]);

    assert_eq!(
        OsVerifier::begin(&edited, &trusted, SIZES).err(),
        Some(OsVerifyError::BadSignature)
    );
}

#[test]
fn a_package_signed_with_a_foreign_key_is_untrusted() {
    let foreign = SigningKey::from_bytes(&[9; 32]);
    let package = OsPackage::build(SoftwareVersion::new(0, 4, 0), b"b", b"r", &foreign).unwrap();

    assert_eq!(
        begin_trusting(&dev_key(), &package).err(),
        Some(OsVerifyError::UntrustedKey)
    );
}

#[test]
fn without_trusted_keys_every_package_is_refused() {
    assert_eq!(
        OsVerifier::begin(package().signed_manifest(), &TrustedKeys::none(), SIZES).err(),
        Some(OsVerifyError::NoTrustedKeys)
    );
}

/// The manifest of `package()` with `change` applied, signed by the trusted
/// key, so that only what the change breaks can refuse it.
fn manifest_changed(change: impl FnOnce(&mut OsManifest)) -> SignedOsManifest {
    let mut manifest = package().manifest().clone();
    change(&mut manifest);
    SignedOsManifest::sign(manifest, &dev_key())
}

fn begin(signed: &SignedOsManifest, sizes: PartitionSizes) -> Result<OsVerifier, OsVerifyError> {
    let trusted = TrustedKeys::from_keys([dev_key().verifying_key()]);
    OsVerifier::begin(signed, &trusted, sizes)
}

#[test]
fn a_boot_image_that_does_not_fit_its_partition_is_refused_at_begin() {
    let signed = manifest_changed(|manifest| {
        manifest.boot.len = 64 * MIB + 1;
        manifest.payload_len = manifest.boot.len + manifest.root.len;
    });

    assert_eq!(
        begin(&signed, SIZES).err(),
        Some(OsVerifyError::PartTooLarge {
            part: OsPart::Boot,
            len: 64 * MIB + 1,
            capacity: 64 * MIB,
        })
    );
}

#[test]
fn a_root_image_that_does_not_fit_its_partition_is_refused_at_begin() {
    let signed = manifest_changed(|manifest| {
        manifest.root.len = 516 * MIB + 1;
        manifest.payload_len = manifest.boot.len + manifest.root.len;
    });

    assert_eq!(
        begin(&signed, SIZES).err(),
        Some(OsVerifyError::PartTooLarge {
            part: OsPart::Root,
            len: 516 * MIB + 1,
            capacity: 516 * MIB,
        })
    );
}

#[test]
fn images_that_fill_their_partitions_exactly_are_accepted() {
    let signed = manifest_changed(|manifest| {
        manifest.boot.len = 64 * MIB;
        manifest.root.len = 516 * MIB;
        manifest.payload_len = 580 * MIB;
    });

    assert!(begin(&signed, SIZES).is_ok());
}

#[test]
fn a_package_for_other_hardware_is_refused_at_begin() {
    let signed = manifest_changed(|manifest| manifest.hardware = "raspberrypi".into());

    assert_eq!(
        begin(&signed, SIZES).err(),
        Some(OsVerifyError::WrongHardware {
            found: "raspberrypi".into()
        })
    );
}

#[test]
fn a_manifest_that_disagrees_with_itself_is_refused_at_begin() {
    let sum_wrong = manifest_changed(|manifest| manifest.payload_len += 1);
    let empty_boot = manifest_changed(|manifest| {
        manifest.payload_len -= manifest.boot.len;
        manifest.boot = Part {
            len: 0,
            sha256: Sha256Hash(Sha256::digest(b"").into()),
        };
    });
    let overflow = manifest_changed(|manifest| {
        manifest.boot.len = u64::MAX;
        manifest.root.len = 2;
        manifest.payload_len = 1;
    });

    for signed in [sum_wrong, empty_boot, overflow] {
        assert_eq!(
            begin(&signed, SIZES).err(),
            Some(OsVerifyError::InconsistentManifest),
            "{:?}",
            signed.manifest()
        );
    }
}

#[test]
fn a_signature_is_checked_before_anything_else_in_the_manifest() {
    let foreign = SigningKey::from_bytes(&[9; 32]);
    let mut manifest = package().manifest().clone();
    manifest.hardware = "raspberrypi".into();
    let signed = SignedOsManifest::sign(manifest, &foreign);

    assert_eq!(
        begin(&signed, SIZES).err(),
        Some(OsVerifyError::UntrustedKey)
    );
}

/// The sender's check (`OsPackage::check_payload`) gives the error a Device
/// gives for the same package, whatever is wrong with its payload or
/// manifest.
#[test]
fn a_sender_checks_the_payload_as_a_device_does() {
    let intact = package();
    let with_payload = |payload: &[u8], change: &dyn Fn(&mut OsManifest)| {
        let mut manifest = package().manifest().clone();
        change(&mut manifest);
        let mut file = SignedOsManifest::sign(manifest, &dev_key()).to_bytes();
        file.extend_from_slice(payload);
        OsPackage::read_from(file.as_slice()).unwrap()
    };
    let payload = intact.payload().to_vec();
    let mut flipped_boot = payload.clone();
    flipped_boot[0] ^= 1;
    let mut flipped_root = payload.clone();
    *flipped_root.last_mut().unwrap() ^= 1;
    let packages = [
        intact.clone(),
        with_payload(&flipped_boot, &|_| {}),
        with_payload(&flipped_root, &|_| {}),
        with_payload(&payload[..payload.len() - 1], &|_| {}),
        with_payload(&[payload.as_slice(), b"!"].concat(), &|_| {}),
        with_payload(&payload, &|manifest| manifest.hardware = "other".into()),
        with_payload(&payload, &|manifest| manifest.payload_len += 1),
        // The whole-payload hash is wrong, both parts are right.
        with_payload(&payload, &|manifest| {
            manifest.payload_sha256 = Sha256Hash([1; 32]);
        }),
    ];
    for package in packages {
        let device = begin_trusting(&dev_key(), &package).and_then(|mut verifier| {
            verifier.update(package.payload())?;
            verifier.finish().map(drop)
        });
        let sender = package.check_payload();
        assert_eq!(sender, device, "{:?}", package.manifest());
    }
}
