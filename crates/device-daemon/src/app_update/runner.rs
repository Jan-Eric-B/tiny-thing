//! The one task that owns what App updates keep (the `state`, the trial
//! under way) and does every step in order: gets the folder ready at start,
//! installs what arrives, watches the trial, and keeps or rolls back. It
//! publishes how far it is ([`Phase`]) for the Begins to check against, and
//! the App update fields of the Device status.

use super::disk::{self, CommitError, Install};
use super::health::LinkEvent;
use super::state::UpdateState;
use super::trial::{Decision, Trial, TrialEvent};
use super::{AppSupervisor, AppUpdates, Phase, Staged, blocking, identity_of, remove_staged};
use device_crash::CrashDir;
use protocol::{AppUpdateState, PackageIdentity, RefusedReason, RollbackReason};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::{broadcast, mpsc};
use tokio::time::Instant;

/// How long the runner waits before it tries again a switch of the links
/// that failed, at first; it doubles up to [`MAX_RETRY_WAIT`].
const FIRST_RETRY_WAIT: Duration = Duration::from_secs(1);
const MAX_RETRY_WAIT: Duration = Duration::from_secs(60);

/// The runner of App updates ([module docs](self)).
#[derive(Debug)]
pub(crate) struct Runner {
    updates: AppUpdates,
    supervisor: Arc<dyn AppSupervisor>,
    crashes: Option<CrashDir>,
    staged: mpsc::UnboundedReceiver<Staged>,
    builtin: Option<PackageIdentity>,
    /// What the `state` says, or would say had a save not failed.
    state: UpdateState,
}

impl Runner {
    pub(super) fn new(
        updates: AppUpdates,
        supervisor: Arc<dyn AppSupervisor>,
        crashes: Option<CrashDir>,
        staged: mpsc::UnboundedReceiver<Staged>,
    ) -> Self {
        Self {
            updates,
            supervisor,
            crashes,
            staged,
            builtin: None,
            state: UpdateState::default(),
        }
    }

    /// Gets the folder ready, then installs what arrives and runs the
    /// trials, for as long as the Device daemon runs. `events` is the Device
    /// app's health feed. Returns at once when the folder cannot be used.
    pub(crate) async fn run(mut self, mut events: broadcast::Receiver<LinkEvent>) {
        let Some(mut trial) = self.open(&mut events).await else {
            return;
        };
        let mut wake = trial
            .as_mut()
            .map(|trial| trial.on(TrialEvent::Timer, Instant::now()));
        loop {
            let decision = tokio::select! {
                Some(staged) = self.staged.recv() => {
                    if trial.is_some() {
                        tracing::warn!("a Device app arrived during a trial; dropped");
                        let _ = blocking(move || remove_staged(&staged.path)).await;
                        continue;
                    }
                    trial = self.install(staged, &mut events).await;
                    trial.as_mut().map(|trial| trial.on(TrialEvent::Timer, Instant::now()))
                }
                event = events.recv() => match event {
                    Ok(event) => trial.as_mut().map(|trial| trial.on(TrialEvent::Link(event), Instant::now())),
                    Err(RecvError::Lagged(missed)) => {
                        tracing::warn!(missed, "missed Device app link events");
                        continue;
                    }
                    // The feed lives as long as the Device daemon.
                    Err(RecvError::Closed) => return,
                },
                () = sleep_until(wake), if trial.is_some() => {
                    trial.as_mut().map(|trial| trial.on(TrialEvent::Timer, Instant::now()))
                }
            };
            match decision {
                None => {}
                Some(Decision::WaitUntil(at)) => wake = Some(Decision::WaitUntil(at)),
                Some(Decision::Healthy) => {
                    trial = None;
                    self.pass().await;
                }
                Some(Decision::Unhealthy(reason)) => {
                    trial = None;
                    self.roll_back(reason).await;
                }
            }
        }
    }

    /// Gets the folder ready ([`disk::open`]) and resumes a trial under way,
    /// with the Device app started again: the one running may be an older
    /// one (the Device daemon stopped between the switch and the restart).
    /// `None` when the folder cannot be used.
    async fn open(&mut self, events: &mut broadcast::Receiver<LinkEvent>) -> Option<Option<Trial>> {
        let dir = self.updates.dir().clone();
        let crashes = self.crashes.clone();
        let opened = match blocking(move || disk::open(&dir, crashes.as_ref())).await {
            Ok(Ok(opened)) => opened,
            Ok(Err(error)) | Err(error) => {
                tracing::error!(%error, app_dir = %self.updates.dir().root().display(), "cannot prepare App updates; refusing them");
                self.updates.publish(|gate| gate.phase = Phase::Unavailable);
                return None;
            }
        };
        self.state = opened.state;
        self.builtin = opened.builtin;
        // A trial to resume always comes with a restart.
        let trial = if opened.restart {
            self.restart_and_start_trial(events).await
        } else {
            None
        };
        let app_update = match opened.resume {
            Some(app) => AppUpdateState::Trial { app },
            None => self.state.outcome,
        };
        tracing::info!(installed = ?opened.installed, ?app_update, "App updates ready");
        self.updates.set_status(|status| {
            status.installed_app = opened.installed;
            status.app_update = app_update;
        });
        self.publish(if trial.is_some() {
            Phase::Trial
        } else {
            Phase::Idle
        });
        Some(trial)
    }

    /// Moves `staged` into place, switches to it and starts the Device app
    /// again; the trial that follows, or `None` when nothing was switched.
    async fn install(
        &mut self,
        staged: Staged,
        events: &mut broadcast::Receiver<LinkEvent>,
    ) -> Option<Trial> {
        let app = identity_of(&staged.manifest);
        self.publish(Phase::Installing);
        let installed = self.updates.inner.status.borrow().update.installed_app;
        if installed.is_some_and(|installed| installed.sha256 == app.sha256) {
            tracing::info!(version = %app.version, "this Device app is installed already");
            let _ = blocking(move || remove_staged(&staged.path)).await;
            self.publish(Phase::Idle);
            self.updates
                .set_status(|status| status.app_update = AppUpdateState::Idle);
            return None;
        }
        let dir = self.updates.dir().clone();
        let state = self.state.clone();
        let installed = blocking(move || disk::install(&dir, &state, &staged))
            .await
            .unwrap_or_else(Install::Failed);
        match installed {
            Install::Switched(next) => self.state = next,
            Install::Failed(error) => {
                tracing::error!(%error, "cannot install the Device app");
                self.publish(Phase::Idle);
                self.updates.refuse(RefusedReason::Storage, Some(app));
                return None;
            }
            // The state says it is on trial: the links must follow.
            Install::NotLinked(next, error) => {
                tracing::error!(%error, "cannot switch to the new Device app yet");
                self.commit_until_done(next).await;
            }
        }
        tracing::info!(version = %app.version, sha256 = %app.sha256, "new Device app installed; on trial");
        let trial = self.restart_and_start_trial(events).await;
        let installed = self.installed().await;
        self.updates.set_status(|status| {
            status.installed_app = installed;
            status.app_update = AppUpdateState::Trial { app };
        });
        self.publish(Phase::Trial);
        trial
    }

    /// Has the Device app started again, then starts the trial of the one
    /// on trial: only links opened from here on count. The links that
    /// opened before are left out even when they open during the restart
    /// (the Device app being replaced reconnecting): `systemctl --no-block`
    /// returns long before a new Device app can connect.
    async fn restart_and_start_trial(
        &mut self,
        events: &mut broadcast::Receiver<LinkEvent>,
    ) -> Option<Trial> {
        self.restart().await;
        while !matches!(
            events.try_recv(),
            Err(TryRecvError::Empty | TryRecvError::Closed)
        ) {}
        self.state
            .on_trial()
            .map(|app| Trial::start(app.version, Instant::now()))
    }

    /// The new Device app passed its trial: keep it.
    async fn pass(&mut self) {
        let next = self.state.passed();
        let dir = self.updates.dir().clone();
        let saved = next.clone();
        if let Err(error) = blocking(move || disk::commit(&dir, &saved))
            .await
            .map_err(CommitError::NotSaved)
            .and_then(|result| result)
        {
            // Harmless: the `state` on the disk still has the trial, so the
            // next start runs it again, and a healthy Device app passes
            // again. The links do not change for a pass.
            tracing::error!(%error, "cannot record that the new Device app is healthy");
        }
        tracing::info!(app = ?next.current.map(|current| current.app), "the new Device app is healthy; kept");
        self.state = next;
        self.publish(Phase::Idle);
        self.updates
            .set_status(|status| status.app_update = AppUpdateState::Idle);
    }

    /// The new Device app failed its trial for `reason`: back to the one
    /// before, and never this one again. Tries until the links follow (the
    /// trial's update stays under way meanwhile, and the failed Device app
    /// runs on), then has the Device app started again.
    pub(super) async fn roll_back(&mut self, reason: RollbackReason) {
        let crashes = self.crashes.clone();
        let crash_report = blocking(move || disk::newest_app_crash_report(crashes.as_ref()))
            .await
            .ok()
            .flatten();
        if let Some(app) = self.state.on_trial() {
            tracing::warn!(version = %app.version, sha256 = %app.sha256, ?reason, ?crash_report, "rolling back the new Device app");
        }
        let next = self.state.rolled_back(reason, crash_report);
        self.commit_until_done(next).await;
        self.restart().await;
        let installed = self.installed().await;
        let outcome = self.state.outcome;
        self.updates.set_status(|status| {
            status.installed_app = installed;
            status.app_update = outcome;
        });
        self.publish(Phase::Idle);
    }

    /// Commits `next` ([`disk::commit`]), trying again with growing waits
    /// until it holds: a state that names a failed Device app, or links that
    /// do not follow the state, must not stay. Cleaning up never fails it.
    async fn commit_until_done(&mut self, next: UpdateState) {
        let mut wait = FIRST_RETRY_WAIT;
        loop {
            let dir = self.updates.dir().clone();
            let saved = next.clone();
            match blocking(move || disk::commit(&dir, &saved)).await {
                Ok(Ok(())) => break,
                Ok(Err(error)) => {
                    tracing::error!(%error, ?wait, "cannot switch the Device app; trying again");
                }
                Err(error) => {
                    tracing::error!(%error, ?wait, "cannot switch the Device app; trying again");
                }
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(MAX_RETRY_WAIT);
        }
        self.state = next;
    }

    /// The Device app that runs, or would run.
    async fn installed(&self) -> Option<PackageIdentity> {
        let dir = self.updates.dir().clone();
        let state = self.state.clone();
        let builtin = self.builtin;
        blocking(move || disk::installed_identity(&dir, &state, builtin))
            .await
            .ok()
            .flatten()
    }

    /// Has the Device app started again, then notes that a rollback's
    /// restart is done (a failed note means one restart more at the next
    /// start).
    async fn restart(&mut self) {
        let supervisor = Arc::clone(&self.supervisor);
        if let Err(error) = blocking(move || supervisor.restart()).await {
            tracing::error!(%error, "cannot restart the Device app");
        }
        if self.state.restart {
            let next = self.state.restarted();
            let dir = self.updates.dir().clone();
            let saved = next.clone();
            match blocking(move || dir.save_state(&saved)).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) | Err(error) => {
                    tracing::warn!(%error, "cannot note that the Device app was restarted");
                }
            }
            self.state = next;
        }
    }

    fn publish(&self, phase: Phase) {
        let failed = self.state.failed_hashes();
        self.updates.publish(|gate| {
            gate.phase = phase;
            gate.failed = failed;
        });
    }
}

/// Waits until the moment a decision asked for; forever without one.
async fn sleep_until(wake: Option<Decision>) {
    match wake {
        Some(Decision::WaitUntil(at)) => tokio::time::sleep_until(at).await,
        _ => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_update::layout::Faults;
    use crate::app_update::{AppDir, AppUpdateConfig};
    use app_package::{AppInfo, Package, SigningKey, TrustedKeys};
    use protocol::local::LOCAL_PROTOCOL_VERSION;
    use protocol::{DeviceStatus, SoftwareVersion};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::watch;

    #[derive(Debug, Default)]
    struct CountingSupervisor(AtomicUsize);

    impl AppSupervisor for CountingSupervisor {
        fn restart(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// A link write that fails once is tried again: the rollback finishes,
    /// the Device app is started again and the status says so.
    #[tokio::test(start_paused = true)]
    async fn a_rollback_whose_switch_fails_is_tried_again_until_it_holds() {
        let folder = test_support::TempFolder::new("runner-rollback-fails");
        let builtin = folder.path().join("builtin");
        std::fs::write(&builtin, b"the built-in Device app").unwrap();
        let dir = AppDir::new(folder.path().join("opt"), builtin);
        let program = b"the new Device app";
        let package = Package::build(
            program.to_vec(),
            AppInfo {
                version: SoftwareVersion::new(0, 3, 0),
                target: super::super::DEVICE_TARGET.to_owned(),
                local_protocol: LOCAL_PROTOCOL_VERSION,
            },
            &SigningKey::from_bytes(&[5; 32]),
        );
        let app = identity_of(package.manifest());
        let opened = disk::open(&dir, None).unwrap();
        let (path, file) = dir.new_staging_file().unwrap();
        drop(file);
        std::fs::write(&path, program).unwrap();
        let staged = Staged {
            path,
            manifest: package.manifest().clone(),
        };
        let Install::Switched(on_trial) = disk::install(&dir, &opened.state, &staged) else {
            panic!("not installed");
        };
        // Steps of the rollback: save, point current (`previous` names the
        // built-in copy already), remove the new Device app.
        let faulty = dir.with_faults(Faults::once_at(1));
        let supervisor = Arc::new(CountingSupervisor::default());
        let status = watch::Sender::new(DeviceStatus::default());
        let (_updates, mut runner) = AppUpdates::new(
            AppUpdateConfig::new(faulty, TrustedKeys::none(), supervisor.clone()),
            status.clone(),
        );
        runner.state = on_trial;
        runner.builtin = opened.builtin;

        runner.roll_back(RollbackReason::Crashed).await;

        assert_eq!(supervisor.0.load(Ordering::SeqCst), 1);
        assert_eq!(
            status.borrow().update.app_update,
            AppUpdateState::RolledBack {
                app,
                reason: RollbackReason::Crashed
            }
        );
        assert_eq!(status.borrow().update.installed_app, opened.builtin);
        assert_eq!(dir.current_program(), dir.builtin());
    }
}
