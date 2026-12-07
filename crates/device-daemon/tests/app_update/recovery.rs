//! The Device daemon stopped and started again during an App update (a
//! crash, a reboot), a `state` it cannot read, and App updates that take a
//! while to get ready.

use super::*;
use app_package::TrustedKeys;
use device_daemon::{AppDir, AppSupervisor, AppUpdateConfig, DaemonConfig, DeviceDaemon};
use protocol::{RefusedReason, RollbackReason};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use test_support::{RunningDaemon, TRUSTED_KEY_SEED, TempFolder, keep_clock_still};

#[tokio::test(start_paused = true)]
async fn a_trial_interrupted_by_a_device_daemon_restart_resumes_with_the_device_app_restarted() {
    let _still = keep_clock_still();
    let mut daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(NEW_APP, NEW);
    daemon.supervisor().script(NEW_APP, StandIn::Good(NEW));
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    client.send_package(&package).await;
    client.status_where(trial_started).await;
    drop(client);
    seconds_pass(10).await;

    daemon.restart().await;

    assert!(trial(&status_now(daemon.tray_address()).await));
    // Whatever ran when the Device daemon stopped may not be the new one.
    assert_eq!(daemon.supervisor().restarts(), 2);
    // A fresh window: 30 seconds from the Device app's new link.
    seconds_pass(25).await;
    assert!(trial(&status_now(daemon.tray_address()).await));
    seconds_pass(7).await;
    let status = status_soon(daemon.tray_address(), idle).await;
    assert_eq!(status.installed_app, Some(identity(&package)));
    assert_eq!(current_program(&daemon), NEW_APP);
}

#[tokio::test(start_paused = true)]
async fn the_third_interruption_of_a_trial_rolls_it_back() {
    let _still = keep_clock_still();
    let mut daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(NEW_APP, NEW);
    daemon.supervisor().script(NEW_APP, StandIn::Good(NEW));
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    client.send_package(&package).await;
    client.status_where(trial_started).await;
    drop(client);

    daemon.restart().await;
    daemon.restart().await;
    assert!(trial(&status_now(daemon.tray_address()).await));
    daemon.restart().await;

    let status = status_now(daemon.tray_address()).await;
    assert_eq!(
        status.app_update,
        AppUpdateState::RolledBack {
            app: identity(&package),
            reason: RollbackReason::Interrupted
        }
    );
    assert_eq!(status.installed_app, Some(builtin_identity()));
    assert_eq!(current_program(&daemon), BUILTIN_APP);
}

/// The Device daemon stopped after it switched to the new Device app but
/// before it had it started: the one running still is the old one, of the
/// same version (every dev build is 0.1.0). Taking that one for the new one
/// would keep a Device app that never ran.
#[tokio::test(start_paused = true)]
async fn a_trial_whose_restart_was_missed_starts_the_new_device_app_when_resumed() {
    let _still = keep_clock_still();
    let mut daemon = start_device_daemon_with_app_updates().await;
    let same_version = device_daemon::DEVICE_DAEMON_VERSION;
    let package = daemon.package(NEW_APP, same_version);
    daemon
        .supervisor()
        .script(NEW_APP, StandIn::CrashesOnStart(same_version));
    daemon.supervisor().miss_next_restart();
    let mut client = ChannelClient::connect(daemon.tray_address()).await;
    client.send_package(&package).await;
    client.status_where(trial_started).await;
    drop(client);

    daemon.restart().await;

    let status = status_soon(daemon.tray_address(), rolled_back).await;
    assert_eq!(
        status.app_update,
        AppUpdateState::RolledBack {
            app: identity(&package),
            reason: RollbackReason::Crashed
        }
    );
    assert_eq!(current_program(&daemon), BUILTIN_APP);
    assert_eq!(
        daemon.supervisor().started(),
        [
            StandIn::Good(same_version),
            StandIn::CrashesOnStart(same_version),
            StandIn::Good(same_version),
        ]
    );
}

/// A `state` that cannot be read (damaged, or written by another version of
/// the Device daemon) must not keep a Device app that was never kept: the
/// one `current` names goes on trial again.
#[tokio::test(start_paused = true)]
async fn an_unreadable_state_puts_the_device_app_current_names_on_trial_again() {
    let _still = keep_clock_still();
    let mut daemon = daemon_with_new_app_installed().await;
    let package = daemon.package(NEW_APP, NEW);
    // It fails from now on, say after an OS update it does not suit.
    daemon
        .supervisor()
        .script(NEW_APP, StandIn::CrashesOnStart(NEW));
    let state = daemon.app_dir().root().join("state");
    std::fs::write(&state, b"not a state the Device daemon wrote").unwrap();

    daemon.restart().await;

    let status = status_soon(daemon.tray_address(), rolled_back).await;
    assert_eq!(
        status.app_update,
        AppUpdateState::RolledBack {
            app: identity(&package),
            reason: RollbackReason::Crashed
        }
    );
    assert_eq!(current_program(&daemon), BUILTIN_APP);
    assert_eq!(
        std::fs::read(daemon.app_dir().root().join("state.unreadable")).unwrap(),
        b"not a state the Device daemon wrote"
    );
}

/// Starts the Device app again only while it is not held; counts the starts
/// and the restarts asked for, held or not.
#[derive(Debug, Default)]
pub(super) struct HeldSupervisor {
    held: Mutex<bool>,
    let_go: Condvar,
    pub(super) restarts: AtomicUsize,
    asked: AtomicUsize,
}

impl HeldSupervisor {
    /// Holds every restart until the returned guard is dropped.
    pub(super) fn hold(&self) -> Held<'_> {
        *self.held.lock().unwrap() = true;
        Held(self)
    }

    /// How many restarts the Device daemon has asked for so far.
    pub(super) fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

pub(super) struct Held<'a>(&'a HeldSupervisor);

impl Drop for Held<'_> {
    fn drop(&mut self) {
        *self.0.held.lock().unwrap() = false;
        self.0.let_go.notify_all();
    }
}

impl AppSupervisor for HeldSupervisor {
    fn restart(&self) -> std::io::Result<()> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let mut held = self.held.lock().unwrap();
        while *held {
            held = self.let_go.wait(held).unwrap();
        }
        self.restarts.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// A Device daemon on loopback ports of its own applying App updates in
/// `app_dir`, and its App updates.
pub(super) async fn run_daemon(
    app_dir: &AppDir,
    supervisor: &Arc<HeldSupervisor>,
) -> (RunningDaemon, device_daemon::AppUpdates) {
    let key = SigningKey::from_bytes(&TRUSTED_KEY_SEED);
    let loopback = SocketAddr::from(([127, 0, 0, 1], 0));
    let daemon = DeviceDaemon::bind(&DaemonConfig {
        tray_address: loopback,
        tray_interface: None,
        app_address: loopback,
    })
    .await
    .unwrap()
    .with_app_updates(AppUpdateConfig::new(
        app_dir.clone(),
        TrustedKeys::from_keys([key.verifying_key()]),
        supervisor.clone(),
    ));
    let updates = daemon.app_updates().unwrap();
    (RunningDaemon::spawn(daemon), updates)
}

/// Getting App updates ready may take long (a slow app partition, a stuck
/// `systemctl`): the Tray app is served meanwhile (ADR-0004), and a Begin is
/// refused as busy at once (the Tray app sends it again later); sent again
/// after the start, it is checked against what the start found.
#[tokio::test(start_paused = true)]
async fn the_tray_app_is_served_while_app_updates_get_ready() {
    let _still = keep_clock_still();
    let folder = TempFolder::new("app-updates-held");
    let builtin = folder.path().join("builtin-device-app");
    std::fs::write(&builtin, BUILTIN_APP).unwrap();
    let app_dir = AppDir::new(folder.path().join("opt"), builtin);
    let supervisor = Arc::new(HeldSupervisor::default());
    let key = SigningKey::from_bytes(&TRUSTED_KEY_SEED);
    let package = app_package::build(
        NEW_APP.to_vec(),
        AppInfo {
            version: NEW,
            target: device_daemon::app_update::DEVICE_TARGET.to_owned(),
            local_protocol: protocol::local::LOCAL_PROTOCOL_VERSION,
        },
        &key,
    );
    // A trial under way, so the next start has the Device app restarted.
    let (first, updates) = run_daemon(&app_dir, &supervisor).await;
    updates.opened().await;
    let mut client = ChannelClient::connect(first.tray_address).await;
    client.send_package(&package).await;
    client.status_where(trial_started).await;
    drop(client);
    first.stop().await;
    let held = supervisor.hold();

    let (second, updates) = run_daemon(&app_dir, &supervisor).await;
    let mut client = ChannelClient::connect(second.tray_address).await;
    let status = client.status().await;
    assert_eq!(status.installed_app, None);
    let other = app_package::build(
        OTHER_APP.to_vec(),
        AppInfo {
            version: NEW,
            target: device_daemon::app_update::DEVICE_TARGET.to_owned(),
            local_protocol: protocol::local::LOCAL_PROTOCOL_VERSION,
        },
        &key,
    );
    client.send(begin(&other)).await;
    let busy = client.answer(status.begins).await;
    assert_eq!(
        busy.app_update,
        AppUpdateState::Refused {
            reason: RefusedReason::Busy,
            app: Some(identity(&other)),
        }
    );

    drop(held);
    updates.opened().await;
    // Checked against the trial the start resumed: refused, the refusal
    // hidden behind the trial (ADR-0009).
    let resumed = client.status_where(trial_started).await;
    client.send(begin(&other)).await;
    let answer = client.answer(resumed.begins).await;
    assert_eq!(
        answer.app_update,
        AppUpdateState::Trial {
            app: identity(&package)
        }
    );
    assert!(trial_started(&answer));
    assert_eq!(supervisor.restarts.load(Ordering::SeqCst), 2);
}

/// An app folder that cannot be used (on the Device: no app partition, so
/// `/opt/tinything` is the read-only built-in folder) leaves the Device
/// daemon serving, without App updates.
#[tokio::test(start_paused = true)]
async fn an_app_folder_that_cannot_be_used_refuses_app_updates_and_serves_on() {
    let _still = keep_clock_still();
    let folder = TempFolder::new("app-updates-not-a-folder");
    let builtin = folder.path().join("builtin-device-app");
    std::fs::write(&builtin, BUILTIN_APP).unwrap();
    let not_a_folder = folder.path().join("opt");
    std::fs::write(&not_a_folder, b"a file").unwrap();
    let supervisor = Arc::new(HeldSupervisor::default());
    let (daemon, updates) = run_daemon(&AppDir::new(not_a_folder, builtin), &supervisor).await;
    updates.opened().await;
    let mut client = ChannelClient::connect(daemon.tray_address).await;
    assert_eq!(client.status().await.installed_app, None);

    let package = app_package::build(
        NEW_APP.to_vec(),
        AppInfo {
            version: NEW,
            target: device_daemon::app_update::DEVICE_TARGET.to_owned(),
            local_protocol: protocol::local::LOCAL_PROTOCOL_VERSION,
        },
        &SigningKey::from_bytes(&TRUSTED_KEY_SEED),
    );
    client.send_package(&package).await;

    assert_eq!(
        client.status_where(refused).await.app_update,
        AppUpdateState::Refused {
            reason: RefusedReason::Unsupported,
            app: None,
        }
    );
}
