//! A new Device app on trial: kept once healthy, rolled back when it
//! crashes, hangs or never draws, and never taken again after that.

use super::recovery::{HeldSupervisor, run_daemon};
use super::*;
use device_daemon::AppDir;
use protocol::{OsUpdateState, RefusedReason, RollbackReason};
use std::sync::Arc;
use test_support::{BUILTIN_APP, TRUSTED_KEY_SEED, TempFolder, keep_clock_still};

#[tokio::test(start_paused = true)]
async fn a_valid_package_is_installed_started_on_trial_and_then_kept() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(NEW_APP, NEW);
    daemon.supervisor().script(NEW_APP, StandIn::Good(NEW));
    let mut client = ChannelClient::connect(daemon.tray_address()).await;

    client.send_package(&package).await;

    let on_trial = client.status_where(trial_started).await;
    assert_eq!(
        on_trial.app_update,
        AppUpdateState::Trial {
            app: identity(&package)
        }
    );
    assert_eq!(on_trial.installed_app, Some(identity(&package)));
    assert_eq!(daemon.supervisor().restarts(), 1);
    assert_eq!(current_program(&daemon), NEW_APP);
    drop(client);

    seconds_pass(25).await;
    assert!(trial(&status_now(daemon.tray_address()).await));
    seconds_pass(7).await;
    let kept = status_soon(daemon.tray_address(), idle).await;
    assert_eq!(kept.installed_app, Some(identity(&package)));
    assert_eq!(current_program(&daemon), NEW_APP);
    assert_eq!(staged_files(&daemon), 0);
}

/// The trial and its deadline start only once a restart went through: with
/// restarts failing for longer than the 60 seconds of a trial (the tries wait
/// 1, 2, 4, ... up to 60 seconds, 123 in all for seven), nothing is rolled
/// back, and the Device app that finally starts passes its own trial.
///
/// Each wait starts when its try has ended, and a try runs in real time
/// (`spawn_blocking`) while the test moves the clock a second per 20 ms of
/// real time: on a busy machine a try (or the install before it) outlasts
/// that, and the restart that goes through comes some seconds later than 123
/// on the clock. So the test waits for the restart and for the trial's end
/// instead of counting the seconds to them; slow tries only move both later,
/// never earlier.
#[tokio::test(start_paused = true)]
async fn the_trial_starts_only_once_a_restart_went_through() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(NEW_APP, NEW);
    daemon.supervisor().script(NEW_APP, StandIn::Good(NEW));
    daemon.supervisor().fail_next_restarts(7);
    let mut client = ChannelClient::connect(daemon.tray_address()).await;

    client.send_package(&package).await;
    client.status_where(trial).await;
    // Past the deadline a trial that had started would have: still on trial,
    // the new Device app never started.
    seconds_pass(70).await;
    assert_eq!(daemon.supervisor().restarts(), 0);
    assert!(trial(&status_now(daemon.tray_address()).await));
    for _ in 0..600 {
        if daemon.supervisor().restarts() > 0 {
            break;
        }
        advance_and_settle(Duration::from_secs(1)).await;
    }
    assert_eq!(daemon.supervisor().restarts(), 1);
    drop(client);
    for _ in 0..90 {
        if !trial(&status_now(daemon.tray_address()).await) {
            break;
        }
        advance_and_settle(Duration::from_secs(1)).await;
    }

    let kept = status_soon(daemon.tray_address(), idle).await;
    assert_eq!(kept.installed_app, Some(identity(&package)));
    assert_eq!(current_program(&daemon), NEW_APP);
    assert_eq!(
        daemon.supervisor().started().last(),
        Some(&StandIn::Good(NEW))
    );
}

#[tokio::test(start_paused = true)]
async fn a_device_app_that_crashes_on_start_is_rolled_back_and_never_taken_again() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(NEW_APP, NEW);
    daemon
        .supervisor()
        .script(NEW_APP, StandIn::CrashesOnStart(NEW));
    let mut client = ChannelClient::connect(daemon.tray_address()).await;

    client.send_package(&package).await;

    let status = client.status_where(rolled_back).await;
    assert_eq!(
        status.app_update,
        AppUpdateState::RolledBack {
            app: identity(&package),
            reason: RollbackReason::Crashed
        }
    );
    assert_eq!(status.installed_app, Some(builtin_identity()));
    assert_eq!(current_program(&daemon), BUILTIN_APP);
    assert_eq!(
        daemon.supervisor().started(),
        [
            StandIn::Good(device_daemon::DEVICE_DAEMON_VERSION),
            StandIn::CrashesOnStart(NEW),
            StandIn::Good(device_daemon::DEVICE_DAEMON_VERSION),
        ]
    );

    client.send(begin(&package)).await;
    assert_eq!(
        client.status_where(refused).await.app_update,
        AppUpdateState::Refused {
            reason: RefusedReason::FailedBefore,
            app: Some(identity(&package)),
        }
    );
}

#[tokio::test(start_paused = true)]
async fn a_rollback_goes_back_to_the_device_app_before_and_survives_a_restart() {
    let _still = keep_clock_still();
    let mut daemon = daemon_with_new_app_installed().await;
    let other = daemon.package(OTHER_APP, SoftwareVersion::new(0, 4, 0));
    daemon.supervisor().script(
        OTHER_APP,
        StandIn::CrashesOnStart(SoftwareVersion::new(0, 4, 0)),
    );
    let mut client = ChannelClient::connect(daemon.tray_address()).await;

    client.send_package(&other).await;
    client.status_where(rolled_back).await;
    drop(client);
    daemon.restart().await;

    let status = status_now(daemon.tray_address()).await;
    assert_eq!(current_program(&daemon), NEW_APP);
    assert_eq!(status.installed_app.map(|app| app.version), Some(NEW));
    assert!(rolled_back(&status));
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    client.send(begin(&other)).await;
    assert_eq!(
        client.status_where(refused).await.app_update,
        AppUpdateState::Refused {
            reason: RefusedReason::FailedBefore,
            app: Some(identity(&other)),
        }
    );
}

#[tokio::test(start_paused = true)]
async fn a_device_app_that_hangs_is_rolled_back_at_60_seconds() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(NEW_APP, NEW);
    daemon.supervisor().script(NEW_APP, StandIn::Hangs);
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    client.send_package(&package).await;
    client.status_where(trial_started).await;
    drop(client);

    advance_and_settle(Duration::from_secs(59)).await;
    assert!(trial(&status_now(daemon.tray_address()).await));
    advance_and_settle(Duration::from_secs(1)).await;

    let status = status_soon(daemon.tray_address(), rolled_back).await;
    assert_eq!(
        status.app_update,
        AppUpdateState::RolledBack {
            app: identity(&package),
            reason: RollbackReason::NeverHealthy
        }
    );
    assert_eq!(current_program(&daemon), BUILTIN_APP);
}

#[tokio::test(start_paused = true)]
async fn a_device_app_that_never_draws_is_rolled_back() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(NEW_APP, NEW);
    daemon
        .supervisor()
        .script(NEW_APP, StandIn::NeverDrawn(NEW));
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    client.send_package(&package).await;
    client.status_where(trial_started).await;
    drop(client);

    seconds_pass(59).await;
    assert!(trial(&status_now(daemon.tray_address()).await));
    seconds_pass(1).await;

    assert_eq!(
        status_soon(daemon.tray_address(), rolled_back)
            .await
            .app_update,
        AppUpdateState::RolledBack {
            app: identity(&package),
            reason: RollbackReason::NeverHealthy
        }
    );
}

#[tokio::test(start_paused = true)]
async fn a_begin_during_a_trial_is_refused_without_hiding_the_trial() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(NEW_APP, NEW);
    daemon.supervisor().script(NEW_APP, StandIn::Good(NEW));
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    client.send_package(&package).await;
    let before = client.status_where(trial_started).await.begins;

    client.send(begin(&daemon.package(OTHER_APP, NEW))).await;
    // Answered with the trial, counted: a Tray app sees its Begin handled.
    let answer = client.status().await;
    assert_eq!(answer.begins, before.wrapping_add(1));
    assert!(trial(&answer), "{answer:?}");
    // Handled after that Begin, and reported: shows the status after it.
    client
        .send(UpdatePart::BeginOs(PackageHead::new(vec![0; 100]).unwrap()))
        .await;

    let status = client
        .status_where(|status| status.os_update != OsUpdateState::Idle)
        .await;
    assert_eq!(
        status.app_update,
        AppUpdateState::Trial {
            app: identity(&package)
        }
    );
    assert_eq!(current_program(&daemon), NEW_APP);
    assert_eq!(staged_files(&daemon), 0);
}

/// While the Device app is being installed (its restart not through yet) the
/// status already shows the trial, so a refusal of another Begin stays
/// hidden behind it: a second Tray app sees a trial of another package, not
/// a Receiving that looks like its Begin was accepted (ADR-0009).
#[tokio::test(start_paused = true)]
async fn a_begin_during_the_install_is_answered_with_the_trial_not_receiving() {
    let _still = keep_clock_still();
    let folder = TempFolder::new("app-updates-install-held");
    let builtin = folder.path().join("builtin-device-app");
    std::fs::write(&builtin, BUILTIN_APP).unwrap();
    let app_dir = AppDir::new(folder.path().join("opt"), builtin);
    let supervisor = Arc::new(HeldSupervisor::default());
    let (daemon, updates) = run_daemon(&app_dir, &supervisor).await;
    updates.opened().await;
    let key = SigningKey::from_bytes(&TRUSTED_KEY_SEED);
    let first = package_with(
        &key,
        NEW_APP,
        device_daemon::app_update::DEVICE_TARGET,
        protocol::local::LOCAL_PROTOCOL_VERSION,
    );
    let second = package_with(
        &key,
        OTHER_APP,
        device_daemon::app_update::DEVICE_TARGET,
        protocol::local::LOCAL_PROTOCOL_VERSION,
    );
    let held = supervisor.hold();
    let mut sender = ChannelClient::connect(daemon.tray_address).await;
    sender.send_package(&first).await;
    // The package is installed and waits for its restart.
    wait_until(|| supervisor.asked() == 1).await;
    let mut other = ChannelClient::connect(daemon.tray_address).await;
    let before = other.status().await;

    other.send(begin(&second)).await;

    let answer = other
        .status_where(|status| status.begins != before.begins)
        .await;
    assert_eq!(answer.begins, before.begins.wrapping_add(1));
    assert_eq!(
        answer.app_update,
        AppUpdateState::Trial {
            app: identity(&first)
        }
    );
    drop(held);
    other
        .status_where(|status| status.installed_app == Some(identity(&first)))
        .await;
    assert_eq!(
        supervisor
            .restarts
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
}
