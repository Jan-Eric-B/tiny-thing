//! App and OS updates refuse each other as busy: an App update would be
//! tried on an OS the Device is about to leave, and a Slot switch would
//! reboot a Device app out of its trial.

use super::*;
use protocol::{AppUpdateState, RefusedReason};
use test_support::{BUILTIN_APP, StandIn, keep_clock_still};

pub(super) const NEW_APP: &[u8] = b"the new Device app, version 0.3.0";
pub(super) const NEW_APP_VERSION: SoftwareVersion = SoftwareVersion::new(0, 3, 0);

pub(super) async fn send_app(client: &mut ChannelClient, package: &app_package::Package) {
    client
        .send(UpdatePart::BeginApp(
            PackageHead::new(package.signed_manifest().to_bytes()).unwrap(),
        ))
        .await;
    for chunk in chunks(package.payload()) {
        client.send(chunk).await;
    }
    client.send(UpdatePart::End).await;
}

#[tokio::test(start_paused = true)]
async fn an_app_update_while_an_os_update_waits_for_its_reboot_is_refused_as_busy() {
    let _still = keep_clock_still();
    let daemon = daemon_on_slot_a().await;
    let os = daemon.os_package(NEW_OS, &boot_image(), &root_image());
    let app = daemon.package(NEW_APP, NEW_APP_VERSION);
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    client.send_os(&os).await;
    let installed = client.status_where(installed).await;
    wait_until(|| daemon.rebooter().reboots() == 1).await;

    send_app(&mut client, &app).await;

    let status = client.answer(installed.begins).await;
    assert_eq!(
        status.app_update,
        AppUpdateState::Refused {
            reason: RefusedReason::Busy,
            app: Some(identity_of_app(&app)),
        }
    );
    assert_eq!(status.os_update, installed.os_update);
    assert_eq!(
        std::fs::read(daemon.app_dir().current_program()).unwrap(),
        BUILTIN_APP
    );

    // Another OS package is refused too, the status still showing the
    // update that waits for its reboot.
    let other = daemon.os_package(SoftwareVersion::new(0, 2, 1), &boot_image(), &root_image());
    client.send_os(&other).await;
    let again = client.answer(status.begins).await;
    assert_eq!(again.os_update, installed.os_update);
    assert_eq!(daemon.rebooter().reboots(), 1);
}

#[tokio::test(start_paused = true)]
async fn an_os_update_during_an_app_trial_is_refused_as_busy_and_nothing_is_written() {
    let _still = keep_clock_still();
    let daemon = daemon_on_slot_a().await;
    let app = daemon.package(NEW_APP, NEW_APP_VERSION);
    daemon
        .supervisor()
        .script(NEW_APP, StandIn::Good(NEW_APP_VERSION));
    let os = daemon.os_package(NEW_OS, &boot_image(), &root_image());
    let partitions_before = partitions(daemon.boot());
    let env_before = daemon.boot().env().unwrap();
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    send_app(&mut client, &app).await;
    let on_trial = client
        .status_where(|status| matches!(status.app_update, AppUpdateState::Trial { .. }))
        .await;

    client.send_os(&os).await;

    let status = client.answer(on_trial.begins).await;
    assert_eq!(
        status.os_update,
        OsUpdateState::Refused {
            reason: RefusedReason::Busy,
            os: Some(os_identity(&os)),
        }
    );
    assert_eq!(status.app_update, on_trial.app_update);
    status_soon(daemon.tray_address(), |_| true).await;
    assert_eq!(partitions(daemon.boot()), partitions_before);
    assert_eq!(daemon.boot().env().unwrap(), env_before);
    assert_eq!(daemon.rebooter().reboots(), 0);
}

/// A Slot on trial decides whether its Device app runs: an App update then
/// would be tried on an OS that may yet be given up.
#[tokio::test(start_paused = true)]
async fn an_app_update_during_an_os_trial_is_refused_as_busy() {
    let _still = keep_clock_still();
    let mut daemon = daemon_on_slot_a().await;
    let (_, os, _) = update(&daemon).await;
    daemon.reboot().await;
    let app = daemon.package(NEW_APP, NEW_APP_VERSION);
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    let on_trial = client.status().await;
    assert_eq!(on_trial.os_update, OsUpdateState::Trial { os });

    send_app(&mut client, &app).await;

    let status = client.answer(on_trial.begins).await;
    assert_eq!(
        status.app_update,
        AppUpdateState::Refused {
            reason: RefusedReason::Busy,
            app: Some(identity_of_app(&app)),
        }
    );
    assert_eq!(status.os_update, OsUpdateState::Trial { os });
    assert_eq!(
        std::fs::read(daemon.app_dir().current_program()).unwrap(),
        BUILTIN_APP
    );
}

pub(super) fn identity_of_app(package: &app_package::Package) -> PackageIdentity {
    PackageIdentity {
        version: package.manifest().version,
        sha256: package.manifest().payload_sha256,
    }
}
