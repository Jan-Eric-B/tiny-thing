//! The Slot rebooted into on trial: Confirmed once the Device app has run and
//! drawn for 30 seconds, given up at once when it crashes, and fallen back
//! from when the Device daemon never runs on it.

use super::busy::{NEW_APP, NEW_APP_VERSION, identity_of_app, send_app};
use super::*;
use device_daemon::DEVICE_DAEMON_VERSION;
use protocol::local::{LOCAL_PROTOCOL_VERSION, LocalProtocolVersion};
use protocol::{AppUpdateState, FallbackReason, ImageKind, OsIdentity, RefusedReason};
use test_support::{BUILTIN_APP, FLASHED_VERSION, StandIn, keep_clock_still};

#[tokio::test(start_paused = true)]
async fn a_good_os_is_confirmed_30_seconds_after_its_device_app_drew() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    let (_, os, target) = update(&daemon).await;

    assert_eq!(daemon.reboot().await, target);

    let status = status_now(daemon.tray_address()).await;
    assert_eq!(status.os_update, OsUpdateState::Trial { os });
    assert_eq!(status.slot, Some(Slot::B));
    assert_eq!(
        status.os,
        Some(OsIdentity {
            version: NEW_OS,
            sha256: Some(os.sha256),
            image: ImageKind::NotStated,
        })
    );
    seconds_pass(29).await;
    assert!(on_trial(&status_now(daemon.tray_address()).await));
    assert_eq!(daemon.boot().env().unwrap()["tt_trial"], "b");
    seconds_pass(2).await;
    let kept = status_soon(daemon.tray_address(), confirmed).await;
    assert_eq!(kept.os_update, OsUpdateState::Confirmed { os });
    let env = daemon.boot().env().unwrap();
    assert_eq!(env["slot_active"], "b");
    assert_eq!(env["slot_b_tries"], "3");
    assert!(!env.contains_key("tt_trial"));
    // Kept from then on: the next boot is no trial.
    assert_eq!(daemon.reboot().await, Slot::B);
    let status = status_now(daemon.tray_address()).await;
    assert_eq!(status.os_update, OsUpdateState::Confirmed { os });
    assert_eq!(daemon.rebooter().reboots(), 1);
}

/// The Device app starts on its own at boot and may have linked and drawn
/// before the Device daemon has decided the boot (here held at its read of
/// the boot environment): its 30 seconds count from the decision.
#[tokio::test(start_paused = true)]
async fn a_device_app_that_linked_before_the_boot_was_decided_confirms_too() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    let (_, os, _) = update(&daemon).await;
    let links = daemon.supervisor().links();
    let held = daemon.boot().hold_env_reads();

    daemon.reboot_unready().await;
    daemon.supervisor().linked_after(links).await;
    seconds_pass(40).await;
    drop(held);
    daemon.ready().await;

    assert!(on_trial(&status_now(daemon.tray_address()).await));
    seconds_pass(29).await;
    assert!(on_trial(&status_now(daemon.tray_address()).await));
    seconds_pass(2).await;
    let kept = status_soon(daemon.tray_address(), confirmed).await;
    assert_eq!(kept.os_update, OsUpdateState::Confirmed { os });
}

#[tokio::test(start_paused = true)]
async fn a_crashing_device_app_gives_the_slot_up_and_its_package_is_never_taken_again() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    let (package, os, _) = update(&daemon).await;
    daemon
        .supervisor()
        .script(BUILTIN_APP, StandIn::CrashesOnStart(DEVICE_DAEMON_VERSION));

    assert_eq!(daemon.reboot().await, Slot::B);

    let gave_up = status_soon(daemon.tray_address(), |status| {
        matches!(status.os_update, OsUpdateState::FellBack { .. })
    })
    .await;
    assert_eq!(
        gave_up.os_update,
        OsUpdateState::FellBack {
            os,
            reason: FallbackReason::AppUnhealthy
        }
    );
    wait_until(|| daemon.rebooter().reboots() == 2).await;
    let env = daemon.boot().env().unwrap();
    assert_eq!(env["slot_active"], "a");
    assert_eq!(env["slot_a_tries"], "3");
    assert_eq!(env["slot_b_tries"], "0");

    // The old OS's Device app runs.
    daemon
        .supervisor()
        .script(BUILTIN_APP, StandIn::Good(DEVICE_DAEMON_VERSION));
    assert_eq!(daemon.reboot().await, Slot::A);
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let before = client.status().await;
    assert_eq!(
        before.os_update,
        OsUpdateState::FellBack {
            os,
            reason: FallbackReason::AppUnhealthy
        }
    );
    assert_eq!(
        before.os,
        Some(OsIdentity {
            version: FLASHED_VERSION.parse().unwrap(),
            sha256: None,
            image: ImageKind::NotStated,
        })
    );
    assert!(!daemon.boot().env().unwrap().contains_key("tt_trial"));
    client.send(begin_os(&package)).await;
    assert_eq!(
        client.answer(before.begins).await.os_update,
        OsUpdateState::Refused {
            reason: RefusedReason::FailedBefore,
            os: Some(os),
        }
    );
    assert_eq!(daemon.rebooter().reboots(), 2);
}

#[tokio::test(start_paused = true)]
async fn three_boots_without_the_device_daemon_fall_back_as_never_confirmed() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    let (package, os, _) = update(&daemon).await;

    // The new OS boots, but its Device daemon never runs: U-Boot counts.
    for _ in 0..3 {
        assert_eq!(daemon.boot().reboot(), Slot::B);
    }
    assert_eq!(daemon.reboot().await, Slot::A);

    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let before = client.status().await;
    assert_eq!(
        before.os_update,
        OsUpdateState::FellBack {
            os,
            reason: FallbackReason::NeverConfirmed
        }
    );
    let env = daemon.boot().env().unwrap();
    assert_eq!(env["slot_active"], "a");
    assert_eq!(env["slot_a_tries"], "3");
    assert!(!env.contains_key("tt_trial"));
    client.send(begin_os(&package)).await;
    assert_eq!(
        client.answer(before.begins).await.os_update,
        OsUpdateState::Refused {
            reason: RefusedReason::FailedBefore,
            os: Some(os),
        }
    );
}

#[tokio::test(start_paused = true)]
async fn a_device_daemon_restart_during_a_trial_resumes_it() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    let (_, os, _) = update(&daemon).await;
    daemon.reboot().await;
    seconds_pass(20).await;

    daemon.restart().await;

    assert_eq!(
        status_now(daemon.tray_address()).await.os_update,
        OsUpdateState::Trial { os }
    );
    // The Device app's link is new: its 30 seconds count again.
    seconds_pass(29).await;
    assert!(on_trial(&status_now(daemon.tray_address()).await));
    seconds_pass(2).await;
    let kept = status_soon(daemon.tray_address(), confirmed).await;
    assert_eq!(kept.os_update, OsUpdateState::Confirmed { os });
    assert_eq!(daemon.boot().booted(), Slot::B);
}

/// The Device app an App update installed states `local` as its local
/// protocol from now on.
fn made_for(daemon: &AppUpdateDaemon, app: &app_package::Package, local: LocalProtocolVersion) {
    let mut manifest = app.manifest().clone();
    manifest.local_protocol = local;
    let name = &manifest.payload_sha256.to_string()[..16];
    let path = daemon
        .app_dir()
        .root()
        .join("versions")
        .join(name)
        .join("manifest");
    std::fs::write(path, postcard::to_stdvec(&manifest).unwrap()).unwrap();
}

/// An OS update whose Device daemon speaks a newer local protocol than the
/// Device app an App update installed: at the start, that Device app (which
/// ran and linked at boot) is dropped for the built-in copy and stopped.
/// Its link ending is no crash of the OS on trial; the built-in copy's run
/// Confirms it.
///
/// The order is pinned: the dropped Device app links before the restart
/// (held until then), and the boot is decided (held at its read of the boot
/// environment) only once the built-in copy has linked too, so every event
/// of the dropped Device app's link waits in the Confirm's feed. The rule
/// leaves out every link older than the restart.
#[tokio::test(start_paused = true)]
async fn a_device_app_dropped_at_start_for_another_local_protocol_does_not_fail_the_trial() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    let app = daemon.package(NEW_APP, NEW_APP_VERSION);
    daemon
        .supervisor()
        .script(NEW_APP, StandIn::Good(NEW_APP_VERSION));
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    send_app(&mut client, &app).await;
    client
        .status_where(|status| status.installed_app == Some(identity_of_app(&app)))
        .await;
    drop(client);
    seconds_pass(32).await;
    status_soon(daemon.tray_address(), |status| {
        status.app_update == AppUpdateState::Idle
    })
    .await;
    let (_, os, _) = update(&daemon).await;
    made_for(
        &daemon,
        &app,
        LocalProtocolVersion(LOCAL_PROTOCOL_VERSION.0 + 1),
    );
    let restarts = daemon.supervisor().restarts();
    let links = daemon.supervisor().links();
    let held_restarts = daemon.supervisor().hold_restarts();
    let held_reads = daemon.boot().hold_env_reads();

    daemon.reboot_unready().await;
    daemon.supervisor().linked_after(links).await;
    drop(held_restarts);
    daemon.supervisor().linked_after(links + 1).await;
    drop(held_reads);
    daemon.ready().await;

    assert_eq!(daemon.supervisor().restarts(), restarts + 1);
    assert_eq!(
        daemon.supervisor().started().last(),
        Some(&StandIn::Good(DEVICE_DAEMON_VERSION))
    );
    assert_eq!(
        std::fs::read(daemon.app_dir().current_program()).unwrap(),
        BUILTIN_APP
    );
    assert!(on_trial(&status_now(daemon.tray_address()).await));
    seconds_pass(31).await;
    let kept = status_soon(daemon.tray_address(), confirmed).await;
    assert_eq!(kept.os_update, OsUpdateState::Confirmed { os });
}
