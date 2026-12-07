//! What every start of the Device daemon makes of the boot: a boot
//! environment reset on the way to the new OS (each direction), a Flash that
//! leaves a stale history behind, a reboot still pending, a Begin sent while
//! the start runs, and the status it publishes.

use super::*;
use protocol::{FallbackReason, OsIdentity};
use test_support::{FLASHED_VERSION, keep_clock_still};

/// A Device Flashed and booted from Slot B (U-Boot told so), with its
/// Device daemon started: an update goes into Slot A, the one U-Boot boots
/// from a reset boot environment.
async fn daemon_on_slot_b() -> AppUpdateDaemon {
    let boot = FakeBoot::flashed();
    boot.set(&[("slot_active", "b")]);
    assert_eq!(boot.reboot(), Slot::B);
    start_device_daemon_with_os_updates(boot).await
}

fn flashed_os() -> Option<OsIdentity> {
    Some(OsIdentity {
        version: FLASHED_VERSION.parse().unwrap(),
        sha256: None,
    })
}

/// A power loss tore the switch to Slot B's write of `uboot.env`: U-Boot
/// boots its defaults (Slot A, the old OS), which is kept; the package is not
/// counted as failed, and may be sent again.
#[tokio::test(start_paused = true)]
async fn a_reset_back_to_the_old_slot_falls_back_as_a_reset_and_the_package_may_come_again() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    let (package, os, _) = update(&daemon).await;
    daemon.boot().damage_env();

    assert_eq!(daemon.reboot().await, Slot::A);

    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let before = client.status().await;
    assert_eq!(
        before.os_update,
        OsUpdateState::FellBack {
            os,
            reason: FallbackReason::BootEnvReset
        }
    );
    assert_eq!(before.os, flashed_os());
    let env = daemon.boot().env().unwrap();
    assert_eq!(env["slot_active"], "a");
    assert_eq!(env["slot_a_tries"], "3");
    client.send(begin_os(&package)).await;
    assert_eq!(
        client.answer(before.begins).await.os_update,
        OsUpdateState::Receiving
    );
}

/// Updated from Slot B into Slot A, the boot environment reset before the
/// reboot: U-Boot's defaults boot Slot A, the new OS, without a trial. The
/// Device daemon reads Slot A back, finds the package, and puts its trial
/// back: nothing unconfirmed is kept.
#[tokio::test(start_paused = true)]
async fn a_reset_into_the_new_slot_puts_its_trial_back_once_it_reads_back_as_the_package() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_b().await;
    let (_, os, target) = update(&daemon).await;
    assert_eq!(target, Slot::A);
    daemon.boot().damage_env();

    assert_eq!(daemon.reboot().await, Slot::A);

    let status = status_now(daemon.tray_address()).await;
    assert_eq!(status.os_update, OsUpdateState::Trial { os });
    assert_eq!(
        status.os,
        Some(OsIdentity {
            version: NEW_OS,
            sha256: Some(os.sha256),
        })
    );
    let env = daemon.boot().env().unwrap();
    assert_eq!(env["slot_active"], "a");
    assert_eq!(env["tt_trial"], "a");
    seconds_pass(31).await;
    let kept = status_soon(daemon.tray_address(), confirmed).await;
    assert_eq!(kept.os_update, OsUpdateState::Confirmed { os });
    assert!(!daemon.boot().env().unwrap().contains_key("tt_trial"));
}

/// A Flash resets the boot environment and writes both Slots, but leaves the
/// history on the data partition: the Slot the history says holds an
/// unconfirmed package now holds the Flashed OS, which is kept, not put on
/// trial under the package's name.
#[tokio::test(start_paused = true)]
async fn a_stale_history_after_a_flash_is_no_trial_and_no_outcome() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_b().await;
    let (_, _, target) = update(&daemon).await;
    assert_eq!(target, Slot::A);

    assert_eq!(daemon.boot().flash(), Slot::A);
    daemon.restart().await;

    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let status = client.status().await;
    assert_eq!(status.os_update, OsUpdateState::Idle);
    assert_eq!(status.slot, Some(Slot::A));
    assert_eq!(status.os, flashed_os());
    let env = daemon.boot().env().unwrap();
    assert_eq!(env["slot_active"], "a");
    assert_eq!(env["slot_a_tries"], "3");
    assert!(!env.contains_key("tt_trial"));
    // Kept, so a package may begin.
    let package = daemon.os_package(SoftwareVersion::new(0, 3, 0), &boot_image(), &root_image());
    client.send(begin_os(&package)).await;
    assert_eq!(
        client.answer(status.begins).await.os_update,
        OsUpdateState::Receiving
    );
}

#[tokio::test(start_paused = true)]
async fn a_begin_during_a_trial_is_refused_as_busy_behind_the_trial() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    let (_, os, _) = update(&daemon).await;
    daemon.reboot().await;
    let other = daemon.os_package(SoftwareVersion::new(0, 3, 0), &boot_image(), &root_image());
    let slot_a = partitions(daemon.boot());
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let before = client.status().await;

    client.send(begin_os(&other)).await;

    let answer = client.answer(before.begins).await;
    assert_eq!(answer.os_update, OsUpdateState::Trial { os });
    assert_eq!(partitions(daemon.boot()), slot_a);
}

/// Stopped between the switch and the reboot (the reboot did not happen): the
/// next start reboots, and a Begin meanwhile is refused as busy behind the
/// package waiting for it.
#[tokio::test(start_paused = true)]
async fn a_reboot_still_pending_at_start_reboots_and_refuses_a_begin() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    let (package, os, _) = update(&daemon).await;
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let before = client.status().await;
    client.send(begin_os(&package)).await;
    assert_eq!(
        client.answer(before.begins).await.os_update,
        OsUpdateState::Installed { os }
    );
    drop(client);

    daemon.restart().await;

    wait_until(|| daemon.rebooter().reboots() == 2).await;
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let before = client.status().await;
    assert_eq!(before.os_update, OsUpdateState::Installed { os });
    client.send(begin_os(&package)).await;
    assert_eq!(
        client.answer(before.begins).await.os_update,
        OsUpdateState::Installed { os }
    );
    assert_eq!(daemon.boot().reboot(), Slot::B);
}

/// A Begin that arrives while the start still runs (here held at its read of
/// the boot environment) waits for it and is answered after it: a Busy would
/// keep the Tray app from sending again on this connection.
#[tokio::test(start_paused = true)]
async fn a_begin_while_the_start_runs_is_answered_after_it_not_refused() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    let package = daemon.os_package(NEW_OS, &boot_image(), &root_image());
    let held = daemon.boot().hold_env_reads();
    daemon.reboot_unready().await;
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let before = client.status().await;
    assert_eq!(before.os, None);

    client.send(begin_os(&package)).await;
    client.no_answer_for_a_while(before.begins).await;
    drop(held);

    let answer = client.answer(before.begins).await;
    assert_eq!(answer.os_update, OsUpdateState::Receiving);
    for chunk in chunks(package.payload()) {
        client.send(chunk).await;
    }
    client.send(UpdatePart::End).await;
    let status = client.status_where(installed).await;
    assert_eq!(
        status.os_update,
        OsUpdateState::Installed {
            os: os_identity(&package)
        }
    );
}

/// A Tray app sends nothing while the status names no OS, and takes Idle for
/// a Device with no update under way: after a reboot into a trial, the first
/// status that names the OS shows the trial already.
#[tokio::test(start_paused = true)]
async fn the_first_status_naming_the_os_after_a_reboot_shows_its_trial() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    let (_, os, _) = update(&daemon).await;
    let held = daemon.boot().hold_env_reads();
    daemon.reboot_unready().await;
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let first = client.status().await;
    assert_eq!(first.os, None);

    drop(held);

    let named = client.status_where(|status| status.os.is_some()).await;
    assert_eq!(named.os_update, OsUpdateState::Trial { os });
    assert_eq!(named.slot, Some(Slot::B));
    assert_eq!(
        named.os,
        Some(OsIdentity {
            version: NEW_OS,
            sha256: Some(os.sha256),
        })
    );
}
