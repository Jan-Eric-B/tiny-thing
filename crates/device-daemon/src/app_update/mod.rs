//! App updates on the Device daemon's side: receiving a signed Device app
//! package (over the update channel or in a session), installing it beside
//! the current one, switching the `current` link, having the Device app
//! started again ([`AppSupervisor`], ADR-0010), and keeping or rolling back
//! the new Device app after its [`Trial`].
//!
//! Everything that touches the disk or hashes runs on `spawn_blocking`: the
//! Device daemon runs on one thread, and its watchdog heartbeat must never
//! wait for a write (ticket 20).
//!
//! What survives a restart of the Device daemon or a reboot is in the
//! [`AppDir`]'s `state`: a trial under way resumes with a fresh deadline, and
//! the third interruption rolls it back; a rollback cut short is finished at
//! start. The order of writes makes each step safe to repeat: the state is
//! written before the links change, both for a switch and for a rollback.

pub(crate) mod health;
mod layout;
mod receive;
mod supervisor;
mod trial;

pub use health::{AppHealth, LinkEvent, LinkId};
pub use layout::{AppDir, PROGRAM};
pub use supervisor::{AppSupervisor, DEVICE_APP_UNIT, NoSupervisor, SystemdSupervisor};
pub use trial::{Decision, HEALTHY_HOLD, TRIAL_DEADLINE, Trial, TrialEvent};

pub(crate) use receive::UpdateReceiver;

use crate::DEVICE_DAEMON_VERSION;
use app_package::{FormatError, Manifest, SignedManifest, TrustedKeys, Verifier, VerifyError};
use device_crash::CrashDir;
use layout::{FailedApp, Link, TrialRecord, UpdateState};
use protocol::local::LOCAL_PROTOCOL_VERSION;
use protocol::{
    AppUpdateState, DeviceStatus, PackageIdentity, RefusedReason, RollbackReason, UpdateStatus,
};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::time::Instant;

/// The Rust target a Device app package must be built for: the Device's.
pub const DEVICE_TARGET: &str = "aarch64-unknown-linux-musl";

/// How many interruptions of a trial (Device daemon restarts, reboots) roll
/// it back: a Device app that keeps taking the Device down with it.
pub const MAX_INTERRUPTIONS: u8 = 3;

/// How App updates are applied on this Device.
#[derive(Debug, Clone)]
pub struct AppUpdateConfig {
    /// The Device app's folder on the app partition, and its built-in copy.
    pub app_dir: AppDir,
    /// The keys packages must be signed with; none refuses every package.
    pub trusted_keys: TrustedKeys,
    /// Starts the Device app again after a switch.
    pub supervisor: Arc<dyn AppSupervisor>,
    /// The target a package must state ([`DEVICE_TARGET`]).
    pub target: String,
    /// Where the Device app's Crash reports are, to name the newest one when
    /// a new Device app is rolled back.
    pub crashes: Option<CrashDir>,
}

impl AppUpdateConfig {
    /// App updates into `app_dir` from packages signed with `trusted_keys`,
    /// for the Device's target, without Crash reports.
    pub fn new(
        app_dir: AppDir,
        trusted_keys: TrustedKeys,
        supervisor: Arc<dyn AppSupervisor>,
    ) -> Self {
        Self {
            app_dir,
            trusted_keys,
            supervisor,
            target: DEVICE_TARGET.to_owned(),
            crashes: None,
        }
    }
}

/// App updates of one Device daemon ([module docs](self)); cheap to clone.
#[derive(Debug, Clone)]
pub struct AppUpdates {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    config: AppUpdateConfig,
    /// The Device status; App updates own its `installed_app` and
    /// `app_update`.
    status: watch::Sender<DeviceStatus>,
    shared: Mutex<Shared>,
    commands: mpsc::UnboundedSender<Command>,
    /// For [`AppUpdates::run`]: the commands, and a trial to resume.
    pending: Mutex<Option<(mpsc::UnboundedReceiver<Command>, Option<PackageIdentity>)>>,
}

#[derive(Debug)]
struct Shared {
    state: UpdateState,
    /// From the End of a package until its trial is over: no new Begin.
    busy: bool,
    /// Counts Begins, so an abandoned transfer resets only its own status.
    generation: u64,
    builtin: Option<PackageIdentity>,
}

#[derive(Debug)]
enum Command {
    Install(Staged),
}

/// A package received whole and checked, waiting in the staging folder.
#[derive(Debug)]
pub(crate) struct Staged {
    path: PathBuf,
    manifest: Manifest,
}

/// A transfer the checks let begin.
#[derive(Debug)]
pub(crate) struct Begun {
    pub(crate) verifier: Verifier,
    pub(crate) generation: u64,
}

/// What [`open`](AppUpdates::open) found and did on the disk.
struct Opened {
    state: UpdateState,
    builtin: Option<PackageIdentity>,
    installed: Option<PackageIdentity>,
    resume: Option<PackageIdentity>,
    restart: bool,
}

impl AppUpdates {
    /// Prepares App updates in the folder of `config`: makes its folders,
    /// empties the staging folder, hashes the built-in copy, finishes a
    /// rollback cut short and resumes (or, at the third interruption, rolls
    /// back) a trial under way. Fails only when the folder cannot be used.
    pub async fn open(config: AppUpdateConfig) -> io::Result<Self> {
        let dir = config.app_dir.clone();
        let crashes = config.crashes.clone();
        let opened = blocking(move || open_blocking(&dir, crashes.as_ref())).await??;
        if opened.restart {
            restart(&config.supervisor).await;
        }
        let app_update = match (&opened.resume, opened.state.outcome) {
            (Some(app), _) => AppUpdateState::Trial { app: *app },
            (None, outcome) => outcome,
        };
        tracing::info!(
            installed = ?opened.installed,
            ?app_update,
            trusted_keys = config.trusted_keys.len(),
            "App updates ready"
        );
        let status = watch::Sender::new(DeviceStatus {
            app_version: None,
            update: UpdateStatus {
                installed_app: opened.installed,
                app_update,
                ..UpdateStatus::default()
            },
        });
        let (commands, received) = mpsc::unbounded_channel();
        Ok(Self {
            inner: Arc::new(Inner {
                config,
                status,
                shared: Mutex::new(Shared {
                    state: opened.state,
                    busy: opened.resume.is_some(),
                    generation: 0,
                    builtin: opened.builtin,
                }),
                commands,
                pending: Mutex::new(Some((received, opened.resume))),
            }),
        })
    }

    /// The Device status, with the App update fields kept by this.
    pub(crate) fn status(&self) -> watch::Sender<DeviceStatus> {
        self.inner.status.clone()
    }

    pub(crate) fn dir(&self) -> &AppDir {
        &self.inner.config.app_dir
    }

    fn shared(&self) -> MutexGuard<'_, Shared> {
        self.inner
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn set_status(&self, change: impl FnOnce(&mut UpdateStatus)) {
        self.inner.status.send_if_modified(|status| {
            let before = status.update.clone();
            change(&mut status.update);
            status.update != before
        });
    }

    /// Reports a refusal of the package `app` (`None` when its head's
    /// signature was not checked). Always notifies, also when the status
    /// was the same refusal already.
    pub(crate) fn refuse(&self, reason: RefusedReason, app: Option<PackageIdentity>) {
        tracing::warn!(?reason, ?app, "App update refused");
        self.inner.status.send_modify(|status| {
            status.update.app_update = AppUpdateState::Refused { reason, app };
        });
    }

    /// Checks the head of a package at its Begin: everything that can be
    /// known before the payload. On success the status is Receiving; a
    /// refusal names the package once its signature is checked.
    pub(crate) fn begin(
        &self,
        head: &[u8],
    ) -> Result<Begun, (RefusedReason, Option<PackageIdentity>)> {
        let mut shared = self.shared();
        let signed = SignedManifest::from_bytes(head).map_err(|error| {
            tracing::info!(%error, "not a Device app package head");
            (refused_for_format(&error), None)
        })?;
        let verifier =
            Verifier::begin(&signed, &self.inner.config.trusted_keys).map_err(|error| {
                // Too large is found after the signature is checked.
                let app = matches!(error, VerifyError::TooLarge { .. })
                    .then(|| identity_of(signed.manifest()));
                (refused_for(&error), app)
            })?;
        let manifest = verifier.manifest();
        let app = Some(identity_of(manifest));
        if shared.busy {
            return Err((RefusedReason::Busy, app));
        }
        if manifest.target != self.inner.config.target {
            tracing::info!(target = manifest.target, "package for another target");
            return Err((RefusedReason::WrongTarget, app));
        }
        if manifest.local_protocol != LOCAL_PROTOCOL_VERSION {
            tracing::info!(local_protocol = %manifest.local_protocol, "package for another local protocol");
            return Err((RefusedReason::LocalProtocol, app));
        }
        if shared.state.failed_before(manifest.payload_sha256) {
            return Err((RefusedReason::FailedBefore, app));
        }
        tracing::info!(version = %manifest.version, sha256 = %manifest.payload_sha256, "receiving a Device app");
        shared.generation += 1;
        let generation = shared.generation;
        drop(shared);
        self.set_status(|status| status.app_update = AppUpdateState::Receiving);
        Ok(Begun {
            verifier,
            generation,
        })
    }

    /// The transfer `generation` was abandoned (a new Begin, the connection
    /// ended): Idle again, unless something newer has happened since.
    pub(crate) fn abandon(&self, generation: u64) {
        if self.shared().generation != generation {
            return;
        }
        tracing::info!("App update abandoned");
        self.set_status(|status| {
            if status.app_update == AppUpdateState::Receiving {
                status.app_update = AppUpdateState::Idle;
            }
        });
    }

    /// The package of transfer `generation` arrived whole and checked:
    /// install it. Refused as Busy if a trial began meanwhile.
    pub(crate) fn received(&self, staged: Staged) -> Result<(), (Staged, RefusedReason)> {
        let mut shared = self.shared();
        if shared.busy {
            return Err((staged, RefusedReason::Busy));
        }
        shared.busy = true;
        drop(shared);
        if let Err(mpsc::error::SendError(Command::Install(staged))) =
            self.inner.commands.send(Command::Install(staged))
        {
            self.shared().busy = false;
            return Err((staged, RefusedReason::Storage));
        }
        Ok(())
    }

    /// Installs what arrives and runs the trials, for as long as the Device
    /// daemon runs. `events` is the Device app's health feed.
    pub(crate) async fn run(self, mut events: broadcast::Receiver<LinkEvent>) {
        let pending = self
            .inner
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some((mut commands, resume)) = pending else {
            return;
        };
        let mut trial = resume.map(|app| {
            tracing::info!(version = %app.version, "resuming the trial of the new Device app");
            Trial::start(app.version, Instant::now())
        });
        let mut wake = trial
            .as_mut()
            .map(|trial| trial.on(TrialEvent::Timer, Instant::now()));
        loop {
            let decision = tokio::select! {
                Some(Command::Install(staged)) = commands.recv() => {
                    // What happened before the switch is not the new Device
                    // app's: only links opened from here on count.
                    while !matches!(
                        events.try_recv(),
                        Err(TryRecvError::Empty | TryRecvError::Closed)
                    ) {}
                    let Some(started) = self.install(staged).await else { continue };
                    trial = Some(started);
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

    /// Moves `staged` into place, switches to it and starts the Device app
    /// again; the trial that follows, or `None` when nothing was switched.
    async fn install(&self, staged: Staged) -> Option<Trial> {
        let app = identity_of(&staged.manifest);
        let installed = self.inner.status.borrow().update.installed_app;
        let dir = self.dir().clone();
        if installed.is_some_and(|installed| installed.sha256 == app.sha256) {
            tracing::info!(version = %app.version, "this Device app is installed already");
            let _ = blocking(move || remove_staged(&staged.path)).await;
            self.shared().busy = false;
            self.set_status(|status| status.app_update = AppUpdateState::Idle);
            return None;
        }
        let mut state = self.shared().state.clone();
        let result = blocking(move || {
            let result = install_blocking(&dir, &mut state, &staged);
            if result.is_err() {
                remove_staged(&staged.path);
            }
            result.map(|()| state)
        })
        .await;
        let state = match result {
            Ok(Ok(state)) => state,
            Ok(Err(error)) | Err(error) => {
                tracing::error!(%error, "cannot install the Device app");
                self.shared().busy = false;
                self.refuse(RefusedReason::Storage, Some(app));
                return None;
            }
        };
        self.shared().state = state;
        tracing::info!(version = %app.version, sha256 = %app.sha256, "new Device app installed; on trial");
        // Started before the Device app is, so its first link counts.
        let trial = Trial::start(app.version, Instant::now());
        restart(&self.inner.config.supervisor).await;
        self.set_status(|status| {
            status.installed_app = Some(app);
            status.app_update = AppUpdateState::Trial { app };
        });
        Some(trial)
    }

    /// The new Device app passed its trial: keep it.
    async fn pass(&self) {
        let dir = self.dir().clone();
        let mut state = self.shared().state.clone();
        let app = state.trial.take().map(|trial| trial.app);
        state.outcome = AppUpdateState::Idle;
        let saved = state.clone();
        if let Err(error) = blocking(move || {
            dir.save_state(&saved)?;
            dir.remove_unlinked()
        })
        .await
        .and_then(|result| result)
        {
            tracing::error!(%error, "cannot record that the new Device app is healthy");
        }
        tracing::info!(app = ?app, "the new Device app is healthy; kept");
        {
            let mut shared = self.shared();
            shared.state = state;
            shared.busy = false;
        }
        self.set_status(|status| status.app_update = AppUpdateState::Idle);
    }

    /// The new Device app failed its trial for `reason`: back to the one
    /// before, and never this one again.
    async fn roll_back(&self, reason: RollbackReason) {
        let dir = self.dir().clone();
        let crashes = self.inner.config.crashes.clone();
        let mut state = self.shared().state.clone();
        let builtin = self.shared().builtin;
        let result = blocking(move || {
            roll_back_blocking(&dir, &mut state, reason, crashes.as_ref())?;
            let installed = installed_identity(&dir, builtin);
            Ok::<_, io::Error>((state, installed))
        })
        .await
        .and_then(|result| result);
        let (state, installed) = match result {
            Ok(done) => done,
            Err(error) => {
                // Repeated at the next start: the state says what is left.
                tracing::error!(%error, "cannot roll back the Device app");
                self.shared().busy = false;
                return;
            }
        };
        let outcome = state.outcome;
        {
            let mut shared = self.shared();
            shared.state = state;
            shared.busy = false;
        }
        restart(&self.inner.config.supervisor).await;
        self.set_status(|status| {
            status.installed_app = installed;
            status.app_update = outcome;
        });
    }
}

/// Which Device app the package with `manifest` carries.
fn identity_of(manifest: &Manifest) -> PackageIdentity {
    PackageIdentity {
        version: manifest.version,
        sha256: manifest.payload_sha256,
    }
}

fn refused_for_format(_error: &FormatError) -> RefusedReason {
    RefusedReason::Malformed
}

fn refused_for(error: &VerifyError) -> RefusedReason {
    match error {
        VerifyError::NoTrustedKeys | VerifyError::UntrustedKey => RefusedReason::UntrustedKey,
        VerifyError::BadSignature => RefusedReason::BadSignature,
        VerifyError::TooLarge { .. } => RefusedReason::TooLarge,
        VerifyError::Length { .. } | VerifyError::HashMismatch => RefusedReason::Damaged,
    }
}

/// Runs `work` off the Device daemon's thread.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)
}

async fn restart(supervisor: &Arc<dyn AppSupervisor>) {
    let supervisor = Arc::clone(supervisor);
    if let Err(error) = blocking(move || supervisor.restart()).await {
        tracing::error!(%error, "cannot restart the Device app");
    }
}

/// Waits until the moment a decision asked for; forever without one.
async fn sleep_until(wake: Option<Decision>) {
    match wake {
        Some(Decision::WaitUntil(at)) => tokio::time::sleep_until(at).await,
        _ => std::future::pending().await,
    }
}

fn remove_staged(path: &std::path::Path) {
    if let Err(error) = std::fs::remove_file(path)
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(%error, path = %path.display(), "cannot remove a staged package");
    }
}

fn open_blocking(dir: &AppDir, crashes: Option<&CrashDir>) -> io::Result<Opened> {
    dir.prepare()?;
    let mut state = dir.load_state();
    let builtin = builtin_identity(dir);
    let mut restart = false;

    // A rollback cut short: the state says the Device app `current` names
    // failed, but the link was not switched back yet.
    if state.trial.is_none()
        && let Some(name) = dir.link(Link::Current)?
        && let Ok(current) = dir.identity(&name)
        && state.failed_before(current.sha256)
    {
        tracing::warn!(version = %current.version, "finishing a rollback cut short");
        roll_back_links(dir)?;
        restart = true;
    }

    let mut resume = None;
    if let Some(trial) = state.trial.as_mut() {
        trial.interruptions += 1;
        let app = trial.app;
        let name = AppDir::name_of(app.sha256);
        let present = dir.identity(&name).is_ok_and(|found| found == app);
        if trial.interruptions >= MAX_INTERRUPTIONS || !present {
            tracing::warn!(version = %app.version, interruptions = trial.interruptions, "the trial of the new Device app was interrupted too often");
            roll_back_blocking(dir, &mut state, RollbackReason::Interrupted, crashes)?;
            restart = true;
        } else {
            dir.save_state(&state)?;
            // A switch cut short after the state was written.
            if dir.link(Link::Current)?.as_deref() != Some(name.as_str()) {
                switch(dir, &name)?;
                restart = true;
            }
            resume = Some(app);
        }
    }
    let installed = installed_identity(dir, builtin);
    Ok(Opened {
        state,
        builtin,
        installed,
        resume,
        restart,
    })
}

/// The built-in copy's identity: the Device daemon's version (both are built
/// into the same TinyThing OS from one release) and the program's hash.
fn builtin_identity(dir: &AppDir) -> Option<PackageIdentity> {
    match layout::hash_file(dir.builtin()) {
        Ok(sha256) => Some(PackageIdentity {
            version: DEVICE_DAEMON_VERSION,
            sha256,
        }),
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                tracing::error!(%error, path = %dir.builtin().display(), "cannot hash the built-in Device app");
            }
            None
        }
    }
}

/// The Device app that runs, or would run: the one `current` names, else the
/// built-in copy.
fn installed_identity(dir: &AppDir, builtin: Option<PackageIdentity>) -> Option<PackageIdentity> {
    match dir.link(Link::Current) {
        Ok(Some(name)) => dir.identity(&name).ok().or(builtin),
        _ => builtin,
    }
}

/// Puts the staged program into its version folder, records the trial, then
/// switches the links.
fn install_blocking(dir: &AppDir, state: &mut UpdateState, staged: &Staged) -> io::Result<()> {
    let name = dir.install(&staged.path, &staged.manifest)?;
    state.trial = Some(TrialRecord {
        app: identity_of(&staged.manifest),
        interruptions: 0,
    });
    state.outcome = AppUpdateState::Idle;
    dir.save_state(state)?;
    if let Err(error) = switch(dir, &name) {
        // Not switched: no trial either.
        state.trial = None;
        let _ = dir.save_state(state);
        return Err(error);
    }
    Ok(())
}

/// `previous` to what `current` names, `current` to `name`.
fn switch(dir: &AppDir, name: &str) -> io::Result<()> {
    let current = dir.link(Link::Current)?;
    if current.as_deref() != Some(name) {
        dir.point(Link::Previous, current.as_deref())?;
    }
    dir.point(Link::Current, Some(name))
}

/// Records the Device app on trial as failed for `reason`, then switches
/// back to the one before it.
fn roll_back_blocking(
    dir: &AppDir,
    state: &mut UpdateState,
    reason: RollbackReason,
    crashes: Option<&CrashDir>,
) -> io::Result<()> {
    if let Some(trial) = state.trial.take() {
        let crash_report = newest_app_crash_report(crashes);
        tracing::warn!(version = %trial.app.version, sha256 = %trial.app.sha256, ?reason, ?crash_report, "rolling back the new Device app");
        if !state.failed_before(trial.app.sha256) {
            state.failed.push(FailedApp {
                app: trial.app,
                reason,
                crash_report,
            });
        }
        state.outcome = AppUpdateState::RolledBack {
            app: trial.app,
            reason,
        };
    }
    dir.save_state(state)?;
    roll_back_links(dir)
}

/// `current` back to what `previous` names (none: the built-in copy).
fn roll_back_links(dir: &AppDir) -> io::Result<()> {
    let previous = dir.link(Link::Previous)?;
    dir.point(Link::Current, previous.as_deref())?;
    dir.point(Link::Previous, None)?;
    dir.remove_unlinked()
}

/// The name of the newest Crash report of the Device app, if any.
fn newest_app_crash_report(crashes: Option<&CrashDir>) -> Option<String> {
    crashes?
        .reports()
        .into_iter()
        .rev()
        .map(|report| report.name().to_owned())
        .find(|name| name.ends_with("-device-app.txt"))
}
