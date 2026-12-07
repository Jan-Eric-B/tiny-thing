//! Heads refused at the Begin: nothing is written into either Slot, the boot
//! environment stays as it was, and nothing reboots. (A package that fell
//! back before is refused as FailedBefore by the same check; its unit tests
//! cover it, since only a give-up at start, ticket 14's P4b, records one.)

use super::*;
use os_package::{OsManifest, Part, SigningKey};
use protocol::{RefusedReason, Sha256Hash};
use sha2::{Digest, Sha256};
use test_support::keep_clock_still;

/// A package of the test images whose manifest names `hardware`, signed
/// with `key`.
fn package_for(hardware: &str, key: &SigningKey) -> OsPackage {
    let (boot, root) = (boot_image(), root_image());
    let part = |image: &[u8]| Part {
        len: image.len() as u64,
        sha256: Sha256Hash(Sha256::digest(image).into()),
    };
    let manifest = OsManifest {
        version: NEW_OS,
        hardware: hardware.to_owned(),
        boot: part(&boot),
        root: part(&root),
    };
    OsPackage::sign(manifest, [boot, root].concat(), key)
}

#[tokio::test(start_paused = true)]
async fn every_head_that_fails_a_check_is_refused_and_nothing_is_written() {
    let _still = keep_clock_still();
    let daemon = daemon_on_slot_a().await;
    let trusted = daemon.signing_key().clone();
    let good = daemon.os_package(NEW_OS, &boot_image(), &root_image());
    let mut bad_signature = good.signed_manifest().to_bytes();
    *bad_signature.last_mut().unwrap() ^= 1;
    let untrusted = package_for(os_package::HARDWARE, &SigningKey::from_bytes(&[9; 32]));
    let other_hardware = package_for("another-thing", &trusted);
    let too_large = daemon.os_package(NEW_OS, &vec![1; FAKE_BOOT_PARTITION + 1], &root_image());
    let app_head = app_package::build(
        b"a Device app".to_vec(),
        app_package::AppInfo {
            version: NEW_OS,
            target: device_daemon::app_update::DEVICE_TARGET.to_owned(),
            local_protocol: protocol::local::LOCAL_PROTOCOL_VERSION,
        },
        &trusted,
    )
    .signed_manifest()
    .to_bytes();
    let cases = [
        (
            "a bad signature",
            bad_signature,
            RefusedReason::BadSignature,
            None,
        ),
        (
            "an untrusted key",
            untrusted.signed_manifest().to_bytes(),
            RefusedReason::UntrustedKey,
            None,
        ),
        (
            "not a head",
            b"not a head".to_vec(),
            RefusedReason::Malformed,
            None,
        ),
        (
            "an App package's head",
            app_head,
            RefusedReason::Malformed,
            None,
        ),
        (
            "another hardware",
            other_hardware.signed_manifest().to_bytes(),
            RefusedReason::WrongTarget,
            Some(os_identity(&other_hardware)),
        ),
        (
            "a boot image larger than its partition",
            too_large.signed_manifest().to_bytes(),
            RefusedReason::TooLarge,
            Some(os_identity(&too_large)),
        ),
    ];
    let partitions_before = partitions(daemon.boot());
    let env_before = daemon.boot().env().unwrap();
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let mut begins = client.status().await.begins;

    for (case, head, reason, os) in cases {
        client
            .send(UpdatePart::BeginOs(PackageHead::new(head).unwrap()))
            .await;
        for chunk in chunks(good.payload()) {
            client.send(chunk).await;
        }
        client.send(UpdatePart::End).await;

        let status = client.answer(begins).await;
        begins = status.begins;
        assert_eq!(
            status.os_update,
            OsUpdateState::Refused { reason, os },
            "{case}"
        );
    }

    // A status sent after every part was handled.
    status_soon(daemon.tray_address(), |_| true).await;
    assert_eq!(partitions(daemon.boot()), partitions_before);
    assert_eq!(daemon.boot().env().unwrap(), env_before);
    assert_eq!(daemon.rebooter().reboots(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_slot_that_cannot_be_told_refuses_every_os_update_as_unsupported() {
    let _still = keep_clock_still();
    let boot = FakeBoot::flashed();
    // The kernel command line names no Slot.
    std::fs::write(boot.cmdline_path(), "root=/dev/mmcblk0p3 ro\n").unwrap();
    let daemon = start_device_daemon_with_os_updates(boot).await;
    let package = daemon.os_package(NEW_OS, &boot_image(), &root_image());
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let before = client.status().await;
    assert_eq!(before.slot, None);

    client.send_os(&package).await;

    let status = client.answer(before.begins).await;
    assert_eq!(
        status.os_update,
        OsUpdateState::Refused {
            reason: RefusedReason::Unsupported,
            os: None,
        }
    );
}
