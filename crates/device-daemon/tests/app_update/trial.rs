//! A new Device app on trial: kept once healthy, rolled back when it
//! crashes, hangs or never draws, and never taken again after that.

use super::*;
use protocol::{OsUpdateState, RefusedReason, RollbackReason};
use test_support::keep_clock_still;

#[tokio::test(start_paused = true)]
async fn a_valid_package_is_installed_started_on_trial_and_then_kept() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(NEW_APP, NEW);
    daemon.supervisor().script(NEW_APP, StandIn::Good(NEW));
    let mut client = ChannelClient::connect(daemon.tray_address()).await;

    client.send_package(&package).await;

    let on_trial = client.status_where(trial).await;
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

/// A restart that fails (`systemctl` cannot run, say) is tried again, and
/// the trial starts only once the new Device app was started: it passes.
#[tokio::test(start_paused = true)]
async fn an_install_whose_first_restart_fails_is_restarted_again_and_kept() {
    let _still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(NEW_APP, NEW);
    daemon.supervisor().script(NEW_APP, StandIn::Good(NEW));
    daemon.supervisor().fail_next_restarts(1);
    let mut client = ChannelClient::connect(daemon.tray_address()).await;

    client.send_package(&package).await;
    // The second try waits a second of the still clock.
    for _ in 0..5 {
        if daemon.supervisor().restarts() > 0 {
            break;
        }
        advance_and_settle(Duration::from_secs(1)).await;
    }
    assert_eq!(daemon.supervisor().restarts(), 1);
    client.status_where(trial).await;
    drop(client);
    seconds_pass(32).await;

    let kept = status_soon(daemon.tray_address(), idle).await;
    assert_eq!(kept.installed_app, Some(identity(&package)));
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
    client.status_where(trial).await;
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
    client.status_where(trial).await;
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
    let before = client.status_where(trial).await.begins;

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
