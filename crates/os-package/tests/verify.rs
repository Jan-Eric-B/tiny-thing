//! The Device daemon's check of an OS package: the head at Begin, before any
//! payload bytes (signature, hardware, sizes against the partitions), then
//! each image as it arrives, attributed to its partition.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use os_package::{
    MAX_PAYLOAD_LEN, OsManifest, OsPackage, OsPart, OsVerifier, OsVerifyError, Part,
    PartitionSizes, PayloadReadError, SignatureError, SignedOsManifest, SigningKey, StreamError,
    TrustedKeys,
};
use protocol::{Sha256Hash, SoftwareVersion};
use sha2::{Digest, Sha256};

const MIB: u64 = 1024 * 1024;

fn dev_key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

/// The partitions of a Slot on the Device: 64 MiB of boot, 516 MiB of root.
const SIZES: PartitionSizes = PartitionSizes::DEVICE;

fn boot_image() -> Vec<u8> {
    // Three blocks of data and zeros after them, so it is trimmed.
    let mut image = b"a stand-in boot image ".repeat(600)[..3 * 4096].to_vec();
    image.resize(16 * 4096, 0);
    image
}

fn trimmed_boot_image() -> Vec<u8> {
    boot_image()[..3 * 4096].to_vec()
}

fn root_image() -> Vec<u8> {
    b"hsqs a stand-in root image ".repeat(1000)
}

fn package() -> OsPackage {
    os_package::build(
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
        .try_for_each(|chunk| verifier.update(chunk).map(drop))
}

fn begin_trusting(key: &SigningKey, package: &OsPackage) -> Result<OsVerifier, OsVerifyError> {
    let trusted = TrustedKeys::from_keys([key.verifying_key()]);
    OsVerifier::begin(package.signed_manifest(), &trusted, SIZES)
}

fn damaged(part: OsPart, error: StreamError) -> OsVerifyError {
    OsVerifyError::Stream { part, error }
}

#[test]
fn the_partitions_of_the_device_set_the_cap_on_a_payload() {
    assert_eq!(
        PartitionSizes::DEVICE,
        PartitionSizes {
            boot: 64 * MIB,
            root: 516 * MIB,
        }
    );
    assert_eq!(MAX_PAYLOAD_LEN, 580 * MIB);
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
    assert_eq!(manifest.payload_len(), 3 * 4096 + 27_000);
}

/// Whatever the chunks, the Device daemon is told which image each byte
/// belongs to, so it writes it to that image's partition.
#[test]
fn each_byte_is_attributed_to_its_image_whatever_the_chunks() {
    let package = package();
    for size in [1, 7, 4096, 3 * 4096, 3 * 4096 + 1, 1 << 20] {
        let mut verifier = begin_trusting(&dev_key(), &package).unwrap();
        let (mut boot, mut root) = (Vec::new(), Vec::new());
        for chunk in package.payload().chunks(size) {
            for (part, bytes) in verifier.update(chunk).unwrap() {
                assert!(!bytes.is_empty(), "chunks of {size}");
                match part {
                    OsPart::Boot => boot.extend_from_slice(bytes),
                    OsPart::Root => root.extend_from_slice(bytes),
                }
            }
        }
        assert!(verifier.finish().is_ok(), "chunks of {size}");
        assert_eq!(boot, trimmed_boot_image(), "chunks of {size}");
        assert_eq!(root, root_image(), "chunks of {size}");
    }
}

#[test]
fn a_chunk_across_the_end_of_the_boot_image_is_split_there() {
    let package = package();
    let boot_len = 3 * 4096;
    let mut verifier = begin_trusting(&dev_key(), &package).unwrap();
    verifier.update(&package.payload()[..boot_len - 2]).unwrap();

    let pieces = verifier
        .update(&package.payload()[boot_len - 2..boot_len + 3])
        .unwrap();

    assert_eq!(pieces.boot, &package.payload()[boot_len - 2..boot_len]);
    assert_eq!(pieces.root, b"hsq");
    assert_eq!(
        pieces.into_iter().map(|(part, _)| part).collect::<Vec<_>>(),
        [OsPart::Boot, OsPart::Root]
    );
}

/// The Device writes the boot image to the start of the boot partition and
/// zero-fills the rest of it (the format's contract, see the crate's docs):
/// the verifier names that stretch.
#[test]
fn the_rest_of_the_boot_partition_after_the_image_is_named_for_zero_filling() {
    let verifier = begin_trusting(&dev_key(), &package()).unwrap();

    assert_eq!(verifier.boot_tail(), 3 * 4096..64 * MIB);
}

#[test]
fn the_identity_of_an_os_is_the_hash_of_its_two_image_hashes() {
    let manifest = package().manifest().clone();
    let mut hashes = Vec::new();
    hashes.extend_from_slice(&Sha256::digest(trimmed_boot_image()));
    hashes.extend_from_slice(&Sha256::digest(root_image()));

    assert_eq!(
        manifest.identity_sha256(),
        Sha256Hash(Sha256::digest(&hashes).into())
    );

    let mut other_root = manifest.clone();
    other_root.root.sha256 = Sha256Hash([1; 32]);
    assert_ne!(other_root.identity_sha256(), manifest.identity_sha256());
    // The order of the images counts.
    let mut swapped = manifest.clone();
    std::mem::swap(&mut swapped.boot, &mut swapped.root);
    assert_ne!(swapped.identity_sha256(), manifest.identity_sha256());
}

#[test]
fn a_flipped_boot_byte_is_a_hash_mismatch_of_the_boot_image() {
    let package = package();
    let mut altered = package.payload().to_vec();
    altered[1234] ^= 0x01;

    let mut verifier = begin_trusting(&dev_key(), &package).unwrap();

    assert_eq!(
        feed(&mut verifier, &altered),
        Err(damaged(OsPart::Boot, StreamError::HashMismatch))
    );
}

/// The boot image is refused as soon as it has arrived whole, before a byte
/// of the root image: that one is not written to a partition for nothing.
#[test]
fn a_damaged_boot_image_is_refused_before_the_root_image_arrives() {
    let package = package();
    let mut boot = trimmed_boot_image();
    boot[0] ^= 1;

    let mut verifier = begin_trusting(&dev_key(), &package).unwrap();

    assert_eq!(
        verifier.update(&boot),
        Err(damaged(OsPart::Boot, StreamError::HashMismatch))
    );
}

#[test]
fn a_flipped_root_byte_is_a_hash_mismatch_of_the_root_image() {
    let package = package();
    let mut altered = package.payload().to_vec();
    let last = altered.len() - 1;
    altered[last] ^= 0x01;

    let mut verifier = begin_trusting(&dev_key(), &package).unwrap();
    feed(&mut verifier, &altered).unwrap();

    assert_eq!(
        verifier.finish(),
        Err(damaged(OsPart::Root, StreamError::HashMismatch))
    );
}

#[test]
fn a_payload_that_ends_early_is_refused_at_end_naming_the_short_image() {
    let package = package();
    let payload = package.payload();

    let mut in_root = begin_trusting(&dev_key(), &package).unwrap();
    feed(&mut in_root, &payload[..payload.len() - 1]).unwrap();
    let mut in_boot = begin_trusting(&dev_key(), &package).unwrap();
    feed(&mut in_boot, &payload[..100]).unwrap();

    assert_eq!(
        in_root.finish(),
        Err(damaged(
            OsPart::Root,
            StreamError::Length {
                expected: 27_000,
                received: 26_999,
            }
        ))
    );
    assert_eq!(
        in_boot.finish(),
        Err(damaged(
            OsPart::Boot,
            StreamError::Length {
                expected: 3 * 4096,
                received: 100,
            }
        ))
    );
}

#[test]
fn a_payload_longer_than_announced_is_refused_as_it_arrives() {
    let package = package();
    let mut verifier = begin_trusting(&dev_key(), &package).unwrap();
    feed(&mut verifier, package.payload()).unwrap();

    assert_eq!(
        verifier.update(b"!"),
        Err(damaged(
            OsPart::Root,
            StreamError::Length {
                expected: 27_000,
                received: 27_001,
            }
        ))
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
        Some(OsVerifyError::Signature(SignatureError::BadSignature))
    );
}

#[test]
fn a_package_signed_with_a_foreign_key_is_untrusted() {
    let foreign = SigningKey::from_bytes(&[9; 32]);
    let package = os_package::build(SoftwareVersion::new(0, 4, 0), b"b", b"r", &foreign).unwrap();

    assert_eq!(
        begin_trusting(&dev_key(), &package).err(),
        Some(OsVerifyError::Signature(SignatureError::UntrustedKey))
    );
}

#[test]
fn without_trusted_keys_every_package_is_refused() {
    assert_eq!(
        OsVerifier::begin(package().signed_manifest(), &TrustedKeys::none(), SIZES).err(),
        Some(OsVerifyError::Signature(SignatureError::NoTrustedKeys))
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
    let signed = manifest_changed(|manifest| manifest.boot.len = 64 * MIB + 1);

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
    let signed = manifest_changed(|manifest| manifest.root.len = 516 * MIB + 1);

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
    });

    let verifier = begin(&signed, SIZES).unwrap();

    assert!(verifier.boot_tail().is_empty());
}

#[test]
fn images_as_large_as_a_u64_are_refused_without_overflowing() {
    let signed = manifest_changed(|manifest| {
        manifest.boot.len = u64::MAX;
        manifest.root.len = u64::MAX;
    });
    let sizes = PartitionSizes {
        boot: u64::MAX,
        root: u64::MAX,
    };

    assert!(begin(&signed, sizes).is_ok());
    assert_eq!(signed.manifest().payload_len(), u64::MAX);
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
fn an_empty_image_is_refused_at_begin() {
    let empty = Part {
        len: 0,
        sha256: Sha256Hash(Sha256::digest(b"").into()),
    };
    let empty_boot = manifest_changed(|manifest| manifest.boot = empty);
    let empty_root = manifest_changed(|manifest| manifest.root = empty);

    assert_eq!(
        begin(&empty_boot, SIZES).err(),
        Some(OsVerifyError::EmptyPart { part: OsPart::Boot })
    );
    assert_eq!(
        begin(&empty_root, SIZES).err(),
        Some(OsVerifyError::EmptyPart { part: OsPart::Root })
    );
}

#[test]
fn a_signature_is_checked_before_anything_else_in_the_manifest() {
    let foreign = SigningKey::from_bytes(&[9; 32]);
    let mut manifest = package().manifest().clone();
    manifest.hardware = "raspberrypi".into();
    let signed = SignedOsManifest::sign(manifest, &foreign);

    assert_eq!(
        begin(&signed, SIZES).err(),
        Some(OsVerifyError::Signature(SignatureError::UntrustedKey))
    );
}

/// The sender's check (`OsPackage::check_payload`) gives the error a Device
/// with the Device's partitions gives for the same package, whatever is
/// wrong with its payload or manifest.
#[test]
fn a_sender_checks_the_payload_as_a_device_does() {
    let intact = package();
    let with_payload = |payload: &[u8], change: &dyn Fn(&mut OsManifest)| {
        let mut manifest = package().manifest().clone();
        change(&mut manifest);
        OsPackage::sign(manifest, payload.to_vec(), &dev_key())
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
        with_payload(&payload[..10], &|_| {}),
        with_payload(&[payload.as_slice(), b"!"].concat(), &|_| {}),
        with_payload(&payload, &|manifest| manifest.hardware = "other".into()),
        with_payload(&payload, &|manifest| manifest.root.len = 0),
        with_payload(&payload, &|manifest| manifest.boot.len = 64 * MIB + 1),
        with_payload(&payload, &|manifest| manifest.boot.len += 1),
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

/// The Tray app holds the head and streams the payload from the package
/// file, instead of reading some 77 MB into memory.
#[test]
fn a_payload_streamed_from_a_package_file_is_checked_as_a_whole_one_is() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("os.ttos");
    let mut bytes = Vec::new();
    package().write_to(&mut bytes).unwrap();
    std::fs::write(&path, &bytes).unwrap();

    let mut file = std::fs::File::open(&path).unwrap();
    let signed = SignedOsManifest::read_from(&mut file).unwrap();
    assert_eq!(&signed, package().signed_manifest());
    assert!(signed.check_payload_from(file).is_ok());

    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(&path, &bytes).unwrap();
    let mut file = std::fs::File::open(&path).unwrap();
    let signed = SignedOsManifest::read_from(&mut file).unwrap();
    assert!(matches!(
        signed.check_payload_from(file),
        Err(PayloadReadError::Payload(OsVerifyError::Stream {
            part: OsPart::Root,
            error: StreamError::HashMismatch,
        }))
    ));
}
