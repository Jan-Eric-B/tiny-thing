//! The one task that owns what App updates keep (the `state`, the trial
//! under way) and does every step in order: gets the folder ready at start,
//! installs what arrives, watches the trial, and keeps or rolls back. It
//! publishes how far it is ([`Phase`]) for the Begins to check against, and
//! the App update fields of the Device status.

use super::disk::{self, CommitError, Install, PrepareError};
use super::health::{AppHealth, LinkEvent, LinkId};
use super::state::UpdateState;
use super::trial::{Decision, Trial, TrialEvent};
use super::{
    AppDir, AppSupervisor, AppUpdates, Phase, Staged, blocking, identity_of, remove_staged,
};
use device_crash::CrashDir;
use protocol::{AppUpdateState, PackageIdentity, RefusedReason, RollbackReason};
use std::convert::Infallible;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, mpsc};
use tokio::time::Instant;

/// How long the runner waits before it tries again a step that must not be
/// skipped (a switch of the links, a restart of the Device app; each step of
/// an OS update), at first; it doubles up to [`MAX_RETRY_WAIT`]. Public so a
/// test on a paused clock can move it on by the wait after a failure it
/// caused.
pub const FIRST_RETRY_WAIT: Duration = Duration::from_secs(1);
const MAX_RETRY_WAIT: Duration = Duration::from_secs(60);

/// The runner of App updates ([module docs](self)).
#[derive(Debug)]
pub(crate) struct Runner {
    updates: AppUpdates,
    dir: AppDir,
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
        dir: AppDir,
        supervisor: Arc<dyn AppSupervisor>,
        crashes: Option<CrashDir>,
        staged: mpsc::UnboundedReceiver<Staged>,
    ) -> Self {
        Self {
            updates,
            dir,
            supervisor,
            crashes,
            staged,
            builtin: None,
            state: UpdateState::default(),
        }
    }

    /// Gets the folder ready, then installs what arrives and runs the
    /// trials, for as long as the Device daemon runs. `events` is the Device
    /// app's health feed, from `health`. Returns at once when the folder
    /// cannot be used.
    pub(crate) async fn run(
        mut self,
        health: AppHealth,
        mut events: broadcast::Receiver<LinkEvent>,
    ) {
        let Some(mut trial) = self.open(&health).await else {
            return;
        };
        let mut wake = trial
            .as_mut()
            .map(|trial| trial.on(TrialEvent::Timer, Instant::now()));
        loop {
            let decision = tokio::select! {
                Some(staged) = self.staged.recv() => {
                    if self.state.on_trial().is_some() {
                        tracing::warn!("a Device app arrived during a trial; dropped");
                        let _ = blocking(move || remove_staged(&staged.path)).await;
                        continue;
                    }
                    trial = self.install(staged, &health).await;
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

    /// Gets the folder ready ([`disk::prepare`], [`disk::follow`]) and
    /// resumes a trial under way, with the Device app started again: the
    /// one running may be an older one (the Device daemon stopped between
    /// the switch and the restart). A `state` that cannot be read and links
    /// that cannot be written are tried again until they work. `None` when
    /// the folder cannot be used.
    async fn open(&mut self, health: &AppHealth) -> Option<Option<Trial>> {
        // A state that cannot be read is tried again; a folder that cannot be
        // used is given up on.
        let prepared = until_done_or_given_up("cannot get App updates ready", || {
            let dir = self.dir.clone();
            let crashes = self.crashes.clone();
            async move {
                match blocking(move || disk::prepare(&dir, crashes.as_ref())).await {
                    Ok(Ok(prepared)) => Ok(prepared),
                    Ok(Err(PrepareError::NotRead(error))) => Err(Attempt::Retry(error)),
                    Ok(Err(PrepareError::Unusable(error))) | Err(error) => {
                        Err(Attempt::Fatal(error))
                    }
                }
            }
        })
        .await;
        let prepared = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                tracing::error!(%error, app_dir = %self.dir.root().display(), "cannot prepare App updates; refusing them");
                self.updates.publish(|gate| gate.phase = Phase::Unavailable);
                return None;
            }
        };
        let opened = until_done("cannot switch the Device app", || {
            let dir = self.dir.clone();
            let prepared = prepared.clone();
            async move { blocking(move || disk::follow(&dir, &prepared)).await? }
        })
        .await;
        self.state = opened.state;
        self.builtin = opened.builtin;
        // A trial to resume always comes with a restart.
        let trial = if opened.restart {
            // Every link opened before the restart is asked for belongs to
            // the Device app it stops.
            let first = health.next_link();
            let trial = self.restart_and_start_trial(first).await;
            self.updates
                .publish(|gate| gate.restarted_at_start = Some(first));
            trial
        } else {
            None
        };
        let on_trial = self.state.on_trial();
        let app_update = on_trial.map_or(self.state.outcome, |app| AppUpdateState::Trial { app });
        tracing::info!(installed = ?opened.installed, ?app_update, "App updates ready");
        self.updates.set_status(|status| {
            status.installed_app = opened.installed;
            status.app_update = app_update;
        });
        self.publish(if on_trial.is_some() {
            Phase::Trial
        } else {
            Phase::Idle
        });
        Some(trial)
    }

    /// Moves `staged` into place, switches to it and starts the Device app
    /// again; the trial that follows, or `None` when nothing was switched.
    async fn install(&mut self, staged: Staged, health: &AppHealth) -> Option<Trial> {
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
        // From here the status shows the trial, also while the install and
        // the restarts take their time: a Begin refused meanwhile stays
        // hidden behind it, and a Tray app sees that its Begin was not
        // taken (ADR-0009). Nothing awaits between the phase and this.
        self.updates
            .set_status(|status| status.app_update = AppUpdateState::Trial { app });
        let dir = self.dir.clone();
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
        let trial = self.restart_and_start_trial(health.next_link()).await;
        let installed = self.installed().await;
        self.updates.set_status(|status| {
            status.installed_app = installed;
            status.app_update = AppUpdateState::Trial { app };
        });
        self.publish(Phase::Trial);
        trial
    }

    /// Has the Device app started again, then starts the trial of the one
    /// on trial, if one is, of the links from `first` on: the next link when
    /// the restart was about to be asked for. The links before it belong to
    /// the Device app being replaced and stay out; the new Device app counts
    /// even when it links before the restart returns, as it can while the
    /// restart is noted on the disk, and its events wait in the feed. A link
    /// of the Device app being replaced that opens during the restart counts
    /// too; the trial ignores it when it reports another version.
    async fn restart_and_start_trial(&mut self, first: LinkId) -> Option<Trial> {
        self.restart().await;
        self.state
            .on_trial()
            .map(|app| Trial::start(app.version, first, Instant::now()))
    }

    /// The new Device app passed its trial: keep it.
    async fn pass(&mut self) {
        let next = self.state.passed();
        let dir = self.dir.clone();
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
        until_done("cannot switch the Device app", || {
            let dir = self.dir.clone();
            let saved = next.clone();
            async move {
                blocking(move || disk::commit(&dir, &saved))
                    .await
                    .map_err(CommitError::NotSaved)?
            }
        })
        .await;
        self.state = next;
    }

    /// The Device app that runs, or would run.
    async fn installed(&self) -> Option<PackageIdentity> {
        let dir = self.dir.clone();
        let state = self.state.clone();
        let builtin = self.builtin;
        blocking(move || disk::installed_identity(&dir, &state, builtin))
            .await
            .ok()
            .flatten()
    }

    /// Has the Device app started again, trying until the supervisor says
    /// it did, then notes that a rollback's restart is done (a failed note
    /// means one restart more at the next start).
    async fn restart(&mut self) {
        until_done("cannot restart the Device app", || {
            let supervisor = Arc::clone(&self.supervisor);
            async move { blocking(move || supervisor.restart()).await? }
        })
        .await;
        if self.state.restart {
            let dir = self.dir.clone();
            let state = self.state.clone();
            match blocking(move || disk::restart_done(&dir, &state)).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) | Err(error) => {
                    tracing::warn!(%error, "cannot note that the Device app was restarted");
                }
            }
            self.state = self.state.restarted();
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

/// How a failed attempt of [`until_done_or_given_up`] goes on.
enum Attempt<R, F> {
    /// Try again after a wait.
    Retry(R),
    /// Give up, with this error.
    Fatal(F),
}

/// Runs `attempt` until it succeeds, logging each failure as `what` and
/// waiting [`FIRST_RETRY_WAIT`] after the first, twice as long after each
/// one after it, up to [`MAX_RETRY_WAIT`]: for steps that must not be
/// skipped.
pub(crate) async fn until_done<T, E, F>(what: &str, mut attempt: impl FnMut() -> F) -> T
where
    E: fmt::Display,
    F: Future<Output = Result<T, E>>,
{
    let done = until_done_or_given_up::<T, E, Infallible, _>(what, || {
        let next = attempt();
        async { next.await.map_err(Attempt::Retry) }
    })
    .await;
    match done {
        Ok(done) => done,
        Err(never) => match never {},
    }
}

/// [`until_done`] for an attempt that may also fail for good
/// ([`Attempt::Fatal`]), which ends the tries with that error.
async fn until_done_or_given_up<T, R, G, F>(
    what: &str,
    mut attempt: impl FnMut() -> F,
) -> Result<T, G>
where
    R: fmt::Display,
    F: Future<Output = Result<T, Attempt<R, G>>>,
{
    let mut wait = FIRST_RETRY_WAIT;
    loop {
        match attempt().await {
            Ok(done) => return Ok(done),
            Err(Attempt::Fatal(error)) => return Err(error),
            Err(Attempt::Retry(error)) => {
                tracing::error!(%error, ?wait, "{what}; trying again");
            }
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(MAX_RETRY_WAIT);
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
    use crate::app_update::health::LinkGuard;
    use crate::app_update::layout::{Faults, Loaded};
    use crate::app_update::trial::{HEALTHY_HOLD, TRIAL_DEADLINE};
    use crate::app_update::{AppDir, AppUpdateConfig};
    use app_package::{AppInfo, SigningKey, TrustedKeys};
    use protocol::local::LOCAL_PROTOCOL_VERSION;
    use protocol::{DeviceStatus, SoftwareVersion};
    use std::io;
    use std::sync::Mutex;
    use tokio::sync::watch;

    /// Fails its first `failing` restarts, as a `systemctl` that cannot run
    /// does; notes at every restart whether the `state` on the disk still
    /// says that a restart is due.
    #[derive(Debug)]
    struct FlakySupervisor {
        dir: AppDir,
        failing: Mutex<usize>,
        due: Mutex<Vec<bool>>,
    }

    impl FlakySupervisor {
        fn new(dir: &AppDir, failing: usize) -> Arc<Self> {
            Arc::new(Self {
                dir: dir.clone(),
                failing: Mutex::new(failing),
                due: Mutex::default(),
            })
        }

        fn due(&self) -> Vec<bool> {
            self.due.lock().unwrap().clone()
        }
    }

    impl AppSupervisor for FlakySupervisor {
        fn restart(&self) -> io::Result<()> {
            let due = matches!(self.dir.load_state(), Ok(Loaded::Read(state)) if state.restart);
            self.due.lock().unwrap().push(due);
            let mut failing = self.failing.lock().unwrap();
            if *failing > 0 {
                *failing -= 1;
                return Err(io::Error::other("systemctl failed"));
            }
            Ok(())
        }
    }

    /// A folder with the built-in copy behind a new Device app on trial.
    struct OnTrial {
        _folder: test_support::TempFolder,
        dir: AppDir,
        builtin: Option<PackageIdentity>,
        state: UpdateState,
        app: PackageIdentity,
    }

    fn on_trial(name: &str) -> OnTrial {
        let folder = test_support::TempFolder::new(name);
        let builtin = folder.path().join("builtin");
        std::fs::write(&builtin, b"the built-in Device app").unwrap();
        let dir = AppDir::new(folder.path().join("opt"), builtin);
        let program = b"the new Device app";
        let package = app_package::build(
            program.to_vec(),
            AppInfo {
                version: SoftwareVersion::new(0, 3, 0),
                target: super::super::DEVICE_TARGET.to_owned(),
                local_protocol: LOCAL_PROTOCOL_VERSION,
            },
            &SigningKey::from_bytes(&[5; 32]),
        );
        let opened = disk::open(&dir, None).unwrap();
        let (path, file) = dir.new_staging_file().unwrap();
        drop(file);
        std::fs::write(&path, program).unwrap();
        let staged = Staged {
            path,
            manifest: package.manifest().clone(),
        };
        let Install::Switched(state) = disk::install(&dir, &opened.state, &staged) else {
            panic!("not installed");
        };
        OnTrial {
            _folder: folder,
            dir,
            builtin: opened.builtin,
            state,
            app: identity_of(package.manifest()),
        }
    }

    /// A runner of App updates in `dir` with `on_trial`'s state.
    fn runner(
        on_trial: &OnTrial,
        dir: AppDir,
        supervisor: Arc<dyn AppSupervisor>,
    ) -> (watch::Sender<DeviceStatus>, Runner) {
        let status = watch::Sender::new(DeviceStatus::default());
        let (_updates, mut runner) = AppUpdates::new(
            AppUpdateConfig::new(dir, TrustedKeys::none(), supervisor),
            status.clone(),
            crate::update_kinds::UnderWay::default(),
        );
        runner.state = on_trial.state.clone();
        runner.builtin = on_trial.builtin;
        (status, runner)
    }

    /// A link write that fails once is tried again: the rollback finishes,
    /// the Device app is started again and the status says so.
    #[tokio::test(start_paused = true)]
    async fn a_rollback_whose_switch_fails_is_tried_again_until_it_holds() {
        let on_trial = on_trial("runner-rollback-fails");
        // Steps of the rollback: save, point current (`previous` names the
        // built-in copy already), remove the new Device app.
        let faulty = on_trial.dir.with_faults(Faults::once_at(1));
        let supervisor = FlakySupervisor::new(&on_trial.dir, 0);
        let (status, mut runner) = runner(&on_trial, faulty, supervisor.clone());

        runner.roll_back(RollbackReason::Crashed).await;

        assert_eq!(supervisor.due().len(), 1);
        assert_eq!(
            status.borrow().update.app_update,
            AppUpdateState::RolledBack {
                app: on_trial.app,
                reason: RollbackReason::Crashed
            }
        );
        assert_eq!(status.borrow().update.installed_app, on_trial.builtin);
        assert_eq!(on_trial.dir.current_program(), on_trial.dir.builtin());
    }

    /// A runner of App updates in `dir`, running, and its handle.
    fn running(
        dir: AppDir,
        supervisor: Arc<dyn AppSupervisor>,
    ) -> (watch::Sender<DeviceStatus>, AppUpdates) {
        running_with(dir, supervisor, AppHealth::default())
    }

    /// [`running`], following the Device app's links on `health`.
    fn running_with(
        dir: AppDir,
        supervisor: Arc<dyn AppSupervisor>,
        health: AppHealth,
    ) -> (watch::Sender<DeviceStatus>, AppUpdates) {
        let status = watch::Sender::new(DeviceStatus::default());
        let (updates, runner) = AppUpdates::new(
            AppUpdateConfig::new(dir, TrustedKeys::none(), supervisor),
            status.clone(),
            crate::update_kinds::UnderWay::default(),
        );
        let feed = health.subscribe();
        tokio::spawn(async move {
            // The feed stays open for as long as the runner runs.
            runner.run(health, feed).await;
        });
        (status, updates)
    }

    /// A supervisor whose Device app, at `version`, has connected, reported
    /// its version and drawn by the time a restart returns: a fast Device
    /// app, or a Device daemon slow to note the restart.
    #[derive(Debug)]
    struct LinksAtOnce {
        health: AppHealth,
        version: SoftwareVersion,
        link: Mutex<Option<LinkGuard>>,
    }

    impl AppSupervisor for LinksAtOnce {
        fn restart(&self) -> io::Result<()> {
            let mut link = self.link.lock().unwrap();
            // The Device app running stops, and its link ends.
            link.take();
            let new = self.health.opened();
            self.health
                .publish(LinkEvent::Version(new.id(), self.version));
            self.health.publish(LinkEvent::Drawn(new.id()));
            *link = Some(new);
            Ok(())
        }
    }

    /// A new Device app that links during its restart, before the trial
    /// begins, still counts for the trial: it is kept after its 30 seconds,
    /// not rolled back at the trial's deadline for never having linked.
    #[tokio::test(start_paused = true)]
    async fn a_new_device_app_that_links_during_its_restart_passes_its_trial() {
        let on_trial = on_trial("runner-links-during-restart");
        let health = AppHealth::default();
        let supervisor = Arc::new(LinksAtOnce {
            health: health.clone(),
            version: on_trial.app.version,
            link: Mutex::default(),
        });

        let (status, updates) = running_with(on_trial.dir.clone(), supervisor, health);
        updates.opened().await;
        tokio::time::sleep(HEALTHY_HOLD + TRIAL_DEADLINE).await;

        assert_eq!(status.borrow().update.app_update, AppUpdateState::Idle);
        assert_eq!(status.borrow().update.installed_app, Some(on_trial.app));
    }

    /// A link that cannot be written while the folder is got ready at start
    /// is tried again, as in a rollback; App updates are not turned off for
    /// the run.
    #[tokio::test(start_paused = true)]
    async fn a_link_that_cannot_be_written_at_start_is_tried_again() {
        let on_trial = on_trial("runner-start-link-fails");
        // As if the Device daemon stopped between saving the trial and
        // switching the link.
        std::fs::remove_file(on_trial.dir.root().join("current")).unwrap();
        // Steps at start: save the interruption, point current.
        let faulty = on_trial.dir.with_faults(Faults::once_at(1));
        let supervisor = FlakySupervisor::new(&on_trial.dir, 0);

        let (status, updates) = running(faulty, supervisor.clone());
        updates.opened().await;

        assert_eq!(updates.phase(), Phase::Trial);
        assert_eq!(
            status.borrow().update.app_update,
            AppUpdateState::Trial { app: on_trial.app }
        );
        assert_ne!(on_trial.dir.current_program(), on_trial.dir.builtin());
        assert_eq!(supervisor.due().len(), 1);
    }

    /// A `state` that cannot be read at start (the disk failed, say) is read
    /// again until it can be; it is neither set aside nor taken for none.
    #[tokio::test(start_paused = true)]
    async fn a_state_that_cannot_be_read_at_start_is_read_again() {
        let on_trial = on_trial("runner-start-read-fails");
        let state = on_trial.dir.root().join("state");
        let saved = std::fs::read(&state).unwrap();
        std::fs::remove_file(&state).unwrap();
        std::fs::create_dir(&state).unwrap();
        let supervisor = FlakySupervisor::new(&on_trial.dir, 0);

        let (status, updates) = running(on_trial.dir.clone(), supervisor);
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(updates.phase(), Phase::Opening);
        std::fs::remove_dir(&state).unwrap();
        std::fs::write(&state, saved).unwrap();
        updates.opened().await;

        assert_eq!(updates.phase(), Phase::Trial);
        assert_eq!(
            status.borrow().update.app_update,
            AppUpdateState::Trial { app: on_trial.app }
        );
    }

    /// A restart that fails (`systemctl` cannot run, say) is not taken for
    /// done: it is tried again, and the `state` keeps the restart due until
    /// one goes through, so a Device daemon stopped meanwhile restarts the
    /// Device app at its next start.
    #[tokio::test(start_paused = true)]
    async fn a_rollback_whose_restart_fails_keeps_the_restart_due_until_one_goes_through() {
        let on_trial = on_trial("runner-restart-fails");
        let supervisor = FlakySupervisor::new(&on_trial.dir, 2);
        let (status, mut runner) = runner(&on_trial, on_trial.dir.clone(), supervisor.clone());

        runner.roll_back(RollbackReason::Crashed).await;

        assert_eq!(supervisor.due(), [true, true, true]);
        let Ok(Loaded::Read(saved)) = on_trial.dir.load_state() else {
            panic!("no state");
        };
        assert!(!saved.restart);
        assert!(matches!(
            status.borrow().update.app_update,
            AppUpdateState::RolledBack { .. }
        ));
    }
}
