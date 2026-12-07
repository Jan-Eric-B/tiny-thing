//! A package written into the inactive Slot, read back, switched to and
//! rebooted into; and one that arrives damaged or is abandoned on the way.

use super::*;
use device_daemon::os_update::SlotPart;
use protocol::RefusedReason;
use test_support::{FAKE_ROOT_PARTITION, keep_clock_still};

#[tokio::test(start_paused = true)]
async fn a_good_update_is_written_into_the_inactive_slot_switched_to_and_rebooted_into() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_os_updates(FakeBoot::flashed()).await;
    let package = daemon.os_package(NEW_OS, &boot_image(), &root_image());
    let os = os_identity(&package);
    let mut client = ChannelClient::connect(daemon.tray_address()).await;

    let before = client.status().await;
    assert_eq!(before.slot, Some(Slot::A));
    assert_eq!(before.os_update, OsUpdateState::Idle);
    client.send_os(&package).await;

    let status = client.status_where(installed).await;
    assert_eq!(status.os_update, OsUpdateState::Installed { os });
    wait_until(|| daemon.rebooter().reboots() == 1).await;
    let env = daemon.boot().env().unwrap();
    assert_eq!(env["slot_active"], "b");
    assert_eq!(env["slot_b_tries"], "3");
    assert_eq!(env["tt_trial"], "b");
    assert_eq!(env["tt_os_b"], format!("{}:{}", os.version, os.sha256));
    let boot = daemon.boot();
    assert_eq!(
        partition(boot, SlotPart::Boot, Slot::B),
        boot_partition_holding(&boot_image())
    );
    let root = partition(boot, SlotPart::Root, Slot::B);
    assert_eq!(&root[..root_image().len()], root_image());
    assert_eq!(
        partition(boot, SlotPart::Root, Slot::A),
        vec![0; FAKE_ROOT_PARTITION]
    );
    assert_eq!(boot.reboot(), Slot::B);
}

#[tokio::test(start_paused = true)]
async fn a_stale_boot_tail_is_zeroed() {
    let _still = keep_clock_still();
    let boot = FakeBoot::flashed();
    // An older OS's boot files after where the new image ends.
    std::fs::write(
        boot.partition(SlotPart::Boot, Slot::B),
        vec![0xee; FAKE_BOOT_PARTITION],
    )
    .unwrap();
    let daemon = start_device_daemon_with_os_updates(boot).await;
    let package = daemon.os_package(NEW_OS, &boot_image(), &root_image());
    let mut client = ChannelClient::connect(daemon.tray_address()).await;

    client.send_os(&package).await;

    wait_until(|| daemon.rebooter().reboots() == 1).await;
    assert_eq!(
        partition(daemon.boot(), SlotPart::Boot, Slot::B),
        boot_partition_holding(&boot_image())
    );
}

#[tokio::test(start_paused = true)]
async fn a_damaged_chunk_is_refused_and_the_active_slot_is_never_written() {
    let _still = keep_clock_still();
    // A byte of the boot image (found once the boot image is whole, within
    // the first chunk) and one of the root image (found at the End).
    for damaged_at in [100, boot_image().len() + 70 * 1024] {
        let boot = FakeBoot::flashed();
        boot.set(&[("slot_active", "a")]);
        for part in [SlotPart::Boot, SlotPart::Root] {
            let size = std::fs::metadata(boot.partition(part, Slot::A))
                .unwrap()
                .len();
            std::fs::write(boot.partition(part, Slot::A), vec![0xaa; size as usize]).unwrap();
        }
        let daemon = start_device_daemon_with_os_updates(boot).await;
        let active_before = partitions(daemon.boot());
        let env_before = daemon.boot().env().unwrap();
        let package = daemon.os_package(NEW_OS, &boot_image(), &root_image());
        let mut payload = package.payload().to_vec();
        payload[damaged_at] ^= 1;
        let mut client = ChannelClient::connect(daemon.tray_address()).await;

        client.send_os_payload(&package, &payload).await;

        let status = client
            .status_where(|status| matches!(status.os_update, OsUpdateState::Refused { .. }))
            .await;
        assert_eq!(
            status.os_update,
            OsUpdateState::Refused {
                reason: RefusedReason::Damaged,
                os: Some(os_identity(&package)),
            },
            "damaged at {damaged_at}"
        );
        let after = partitions(daemon.boot());
        for part in ["Boot A", "Root A"] {
            assert_eq!(after[part], active_before[part], "{part}");
        }
        assert_eq!(daemon.boot().env().unwrap(), env_before);
        assert_eq!(daemon.rebooter().reboots(), 0);
        assert_eq!(daemon.boot().reboot(), Slot::A);
    }
}

#[tokio::test(start_paused = true)]
async fn an_unplug_mid_transfer_leaves_the_boot_environment_alone_and_a_later_begin_starts_over() {
    let _still = keep_clock_still();
    let daemon = daemon_on_slot_a().await;
    let env_before = daemon.boot().env().unwrap();
    let package = daemon.os_package(NEW_OS, &boot_image(), &root_image());
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    client.send(begin_os(&package)).await;
    client.send(chunks(package.payload()).next().unwrap()).await;
    client
        .status_where(|status| status.os_update == OsUpdateState::Receiving)
        .await;

    drop(client);

    status_soon(daemon.tray_address(), |status| {
        status.os_update == OsUpdateState::Idle
    })
    .await;
    assert_eq!(daemon.boot().env().unwrap(), env_before);
    assert_eq!(daemon.rebooter().reboots(), 0);

    let mut again = ChannelClient::connect(daemon.tray_address()).await;
    again.send_os(&package).await;

    again.status_where(installed).await;
    wait_until(|| daemon.rebooter().reboots() == 1).await;
    assert_eq!(daemon.boot().env().unwrap()["tt_trial"], "b");
    assert_eq!(daemon.boot().reboot(), Slot::B);
}

#[tokio::test(start_paused = true)]
async fn an_update_is_written_into_slot_a_when_slot_b_booted() {
    let _still = keep_clock_still();
    let boot = FakeBoot::flashed();
    boot.set(&[("slot_active", "b")]);
    assert_eq!(boot.reboot(), Slot::B);
    let daemon = start_device_daemon_with_os_updates(boot).await;
    let package = daemon.os_package(NEW_OS, &boot_image(), &root_image());
    let mut client = ChannelClient::connect(daemon.tray_address()).await;

    assert_eq!(client.status().await.slot, Some(Slot::B));
    client.send_os(&package).await;

    wait_until(|| daemon.rebooter().reboots() == 1).await;
    assert_eq!(daemon.boot().env().unwrap()["tt_trial"], "a");
    assert_eq!(
        partition(daemon.boot(), SlotPart::Boot, Slot::A),
        boot_partition_holding(&boot_image())
    );
    assert_eq!(daemon.boot().reboot(), Slot::A);
}
