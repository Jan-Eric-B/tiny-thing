//! App updates on the Device daemon's side: receiving a signed Device app
//! package (over the update channel or in a session), installing it beside
//! the current one, switching the `current` link, having the Device app
//! started again ([`AppSupervisor`], ADR-0010), and keeping or rolling back
//! the new Device app after its trial.
//!
//! Two halves: [`AppUpdates`], a cheap handle each Tray app connection uses
//! to check and hand over the packages it receives (`receive`), and the
//! runner (`runner`), one task that owns everything kept (the `state`, the
//! trial) and does the rest in order. The runner publishes how far it is
//! (`Phase`), which the handle checks a Begin against.
//!
//! Everything that touches the disk or hashes runs on `spawn_blocking`
//! (`disk`): the Device daemon runs on one thread, and its watchdog
//! heartbeat must never wait for a write (ticket 20). That includes getting
//! ready at start, so the Device daemon serves the Tray app meanwhile
//! (ADR-0004).
//!
//! What survives a restart of the Device daemon or a reboot is the `state`:
//! it names the Device app of each link, and the links are made to follow
//! it after every change and at every start. A trial under way resumes with
//! a fresh deadline and the Device app started again; the third
//! interruption rolls it back.

mod disk;
pub(crate) mod health;
mod layout;
pub(crate) mod receive;
mod runner;
mod state;
mod supervisor;
mod trial;

pub use layout::AppDir;
pub use runner::FIRST_RETRY_WAIT;
pub use supervisor::{AppSupervisor, NoSupervisor, SystemdSupervisor};

pub(crate) use health::{AppHealth, LinkEvent, LinkId};
pub(crate) use runner::{Runner, until_done};
pub(crate) use trial::{Decision, Trial, TrialEvent};

use crate::update_kinds::{self, UnderWay, UpdateKind};
use app_package::{Manifest, SignedManifest, TrustedKeys, Verifier, VerifyError};
use device_crash::CrashDir;
use protocol::local::LOCAL_PROTOCOL_VERSION;
use protocol::{
    AppUpdateState, DeviceStatus, PackageIdentity, RefusedReason, Sha256Hash, UpdateStatus,
};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::{mpsc, watch};

/// The Rust target a Device app package must be built for: the Device's.
pub const DEVICE_TARGET: &str = "aarch64-unknown-linux-musl";

/// How many interruptions of a trial (Device daemon restarts, reboots) roll
/// it back: a Device app that keeps taking the Device down with it.
pub(crate) const MAX_INTERRUPTIONS: u8 = 3;

/// How App updates are applied on this Device.
#[derive(Debug, Clone)]
pub struct AppUpdateConfig {
    /// The Device app's folder on the app partition, and its built-in copy.
    pub app_dir: AppDir,
    /// The keys packages must be signed with; none refuses every package.
    pub trusted_keys: TrustedKeys,
    /// Starts the Device app again after a switch.
    pub supervisor: Arc<dyn AppSupervisor>,
    /// Where the Device app's Crash reports are, to name the newest one when
    /// a new Device app is rolled back.
    pub crashes: Option<CrashDir>,
}

impl AppUpdateConfig {
    /// App updates into `app_dir` from packages signed with `trusted_keys`,
    /// without Crash reports.
    pub fn new(
        app_dir: AppDir,
        trusted_keys: TrustedKeys,
        supervisor: Arc<dyn AppSupervisor>,
    ) -> Self {
        Self {
            app_dir,
            trusted_keys,
            supervisor,
            crashes: None,
        }
    }
}

/// How far App updates are. The runner publishes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Getting the folder ready at start: a Begin is refused as busy, and
    /// the Tray app sends it again later.
    Opening,
    /// The folder cannot be used: every App update is refused as
    /// unsupported, as without App updates.
    Unavailable,
    /// Nothing under way: a package may begin.
    Idle,
    /// A package arrived whole and is being installed (the status shows its
    /// Trial already).
    Installing,
    /// A new Device app is on trial.
    Trial,
}

impl Phase {
    /// An update is under way whose state the status shows: a refusal of
    /// another package does not replace it.
    fn under_way(self) -> bool {
        matches!(self, Self::Installing | Self::Trial)
    }

    /// An OS update's Begin is refused as busy ([`UnderWay`]).
    fn blocks_os(self) -> bool {
        matches!(self, Self::Opening | Self::Installing | Self::Trial)
    }
}

/// What a Begin is checked against, as the runner last published it.
#[derive(Debug, Clone)]
pub(crate) struct Gate {
    pub(crate) phase: Phase,
    /// The hashes of the Device apps that failed their trial.
    pub(crate) failed: Vec<Sha256Hash>,
    /// Getting ready at start had the Device app started again (a trial
    /// resumed, `current` changed, a rollback's restart was due): the first
    /// link that can be the restarted Device app's (every one before it
    /// belongs to the Device app stopped). Set once the restart went
    /// through, before the phase leaves Opening.
    pub(crate) restarted_at_start: Option<LinkId>,
}

/// App updates of one Device daemon ([module docs](self)); cheap to clone.
#[derive(Debug, Clone)]
pub struct AppUpdates {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    trusted_keys: TrustedKeys,
    /// `None` without App updates ([`AppUpdates::unavailable`]): nothing is
    /// ever staged then.
    app_dir: Option<AppDir>,
    /// The Device status; App updates own its `installed_app` and
    /// `app_update`.
    status: watch::Sender<DeviceStatus>,
    gate: watch::Sender<Gate>,
    /// Counts Begins, so an abandoned transfer resets only its own status.
    generation: AtomicU64,
    /// Packages received whole, to the runner.
    staged: mpsc::UnboundedSender<Staged>,
    /// Whether an App or an OS update is under way: each refuses the other.
    under_way: UnderWay,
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
    /// Where the package is staged.
    pub(crate) dir: AppDir,
}

impl AppUpdates {
    /// App updates as `config` says, reporting in `status`; the runner gets
    /// the folder ready once it runs.
    pub(crate) fn new(
        config: AppUpdateConfig,
        status: watch::Sender<DeviceStatus>,
        under_way: UnderWay,
    ) -> (Self, Runner) {
        let (staged, received) = mpsc::unbounded_channel();
        under_way.set(UpdateKind::App, Phase::Opening.blocks_os());
        let updates = Self {
            inner: Arc::new(Inner {
                trusted_keys: config.trusted_keys,
                app_dir: Some(config.app_dir.clone()),
                status,
                gate: watch::Sender::new(Gate {
                    phase: Phase::Opening,
                    failed: Vec::new(),
                    restarted_at_start: None,
                }),
                generation: AtomicU64::new(0),
                staged,
                under_way,
            }),
        };
        let runner = Runner::new(
            updates.clone(),
            config.app_dir,
            config.supervisor,
            config.crashes,
            received,
        );
        (updates, runner)
    }

    /// No App updates (a Device daemon without an app folder): every one is
    /// refused as unsupported, as when the folder cannot be used. There is
    /// no runner, so the phase stays [`Phase::Unavailable`], and no folder.
    pub(crate) fn unavailable(status: watch::Sender<DeviceStatus>, under_way: UnderWay) -> Self {
        let (staged, _) = mpsc::unbounded_channel();
        Self {
            inner: Arc::new(Inner {
                trusted_keys: TrustedKeys::none(),
                app_dir: None,
                status,
                gate: watch::Sender::new(Gate {
                    phase: Phase::Unavailable,
                    failed: Vec::new(),
                    restarted_at_start: None,
                }),
                generation: AtomicU64::new(0),
                staged,
                under_way,
            }),
        }
    }

    /// Waits until App updates are ready, or known to be unavailable: the
    /// folder was got ready at start, and a trial under way resumed.
    pub async fn opened(&self) {
        let mut gate = self.inner.gate.subscribe();
        // The sender lives as long as `self`.
        let _ = gate.wait_for(|gate| gate.phase != Phase::Opening).await;
    }

    /// Waits until getting ready at start has had the Device app started
    /// again, or is done without: the first link that can be the restarted
    /// Device app's, if there was a restart. A link before it belongs to the
    /// Device app stopped, which an OS update's Confirm must not count.
    pub(crate) async fn restarted_at_start(&self) -> Option<LinkId> {
        let mut gate = self.inner.gate.subscribe();
        // The sender lives as long as `self`.
        gate.wait_for(|gate| gate.restarted_at_start.is_some() || gate.phase != Phase::Opening)
            .await
            .ok()
            .and_then(|gate| gate.restarted_at_start)
    }

    fn set_status(&self, change: impl FnOnce(&mut UpdateStatus)) {
        update_kinds::set_status(&self.inner.status, change);
    }

    fn publish(&self, change: impl FnOnce(&mut Gate)) {
        self.inner.gate.send_modify(change);
        self.inner
            .under_way
            .set(UpdateKind::App, self.phase().blocks_os());
    }

    fn phase(&self) -> Phase {
        self.inner.gate.borrow().phase
    }

    /// Reports a refusal of the package `app` (`None` when its head's
    /// signature was not checked), except while an update is under way: its
    /// state stays in the status, and the Tray app waits for it.
    pub(crate) fn refuse(&self, reason: RefusedReason, app: Option<PackageIdentity>) {
        // Read before the status is locked.
        let under_way = self.phase().under_way();
        self.set_status(|status| show_refusal(status, under_way, reason, app));
    }

    /// Publishes the answer to a Begin: `change`, with the Begin counted
    /// ([`UpdateStatus::begins`]), so the answer always goes out, also when
    /// it shows what the status showed before (ADR-0009).
    pub(crate) fn answer_begin(&self, change: impl FnOnce(&mut UpdateStatus)) {
        update_kinds::answer_begin(&self.inner.status, change);
    }

    /// Checks the head of a package at its Begin (everything that can be
    /// known before the payload) and answers it: Receiving, or a refusal
    /// that names the package once its signature is checked.
    pub(crate) fn begin(&self, head: &[u8]) -> Option<Begun> {
        match self.check_begin(head) {
            Ok(begun) => {
                self.answer_begin(|status| status.app_update = AppUpdateState::Receiving);
                Some(begun)
            }
            Err((reason, app)) => {
                let under_way = self.phase().under_way();
                self.answer_begin(|status| show_refusal(status, under_way, reason, app));
                None
            }
        }
    }

    fn check_begin(&self, head: &[u8]) -> Result<Begun, (RefusedReason, Option<PackageIdentity>)> {
        let dir = match &self.inner.app_dir {
            Some(dir) if self.phase() != Phase::Unavailable => dir,
            _ => return Err((RefusedReason::Unsupported, None)),
        };
        let signed = SignedManifest::from_bytes(head).map_err(|error| {
            tracing::info!(%error, "not a Device app package head");
            (RefusedReason::Malformed, None)
        })?;
        let verifier = Verifier::begin(&signed, &self.inner.trusted_keys).map_err(|error| {
            // Too large is found after the signature is checked.
            let app = matches!(error, VerifyError::TooLarge { .. })
                .then(|| identity_of(signed.manifest()));
            (refused_for(&error), app)
        })?;
        let manifest = verifier.manifest();
        let app = Some(identity_of(manifest));
        {
            let gate = self.inner.gate.borrow();
            if gate.phase != Phase::Idle || self.inner.under_way.is(UpdateKind::Os) {
                return Err((RefusedReason::Busy, app));
            }
            if manifest.target != DEVICE_TARGET {
                tracing::info!(target = manifest.target, "package for another target");
                return Err((RefusedReason::WrongTarget, app));
            }
            if manifest.local_protocol != LOCAL_PROTOCOL_VERSION {
                tracing::info!(local_protocol = %manifest.local_protocol, "package for another local protocol");
                return Err((RefusedReason::LocalProtocol, app));
            }
            if gate.failed.contains(&manifest.payload_sha256) {
                return Err((RefusedReason::FailedBefore, app));
            }
        }
        tracing::info!(version = %manifest.version, sha256 = %manifest.payload_sha256, "receiving a Device app");
        let generation = self.inner.generation.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(Begun {
            verifier,
            generation,
            dir: dir.clone(),
        })
    }

    /// The transfer `generation` was abandoned (a new Begin, the connection
    /// ended): Idle again, unless something newer has happened since.
    pub(crate) fn abandon(&self, generation: u64) {
        if self.inner.generation.load(Ordering::SeqCst) != generation {
            return;
        }
        tracing::info!("App update abandoned");
        self.set_status(|status| {
            if status.app_update == AppUpdateState::Receiving {
                status.app_update = AppUpdateState::Idle;
            }
        });
    }

    /// A package arrived whole and checked: hands it to the runner, which
    /// installs it unless an update is under way by then. Refused as a
    /// storage failure when there is no runner (any more).
    pub(crate) fn received(&self, staged: Staged) -> Result<(), (Staged, RefusedReason)> {
        // Under way from now on, before the runner gets round to it: an OS
        // update's Begin in between would not see the install coming.
        self.inner.under_way.set(UpdateKind::App, true);
        self.inner
            .staged
            .send(staged)
            .map_err(|mpsc::error::SendError(staged)| {
                self.inner
                    .under_way
                    .set(UpdateKind::App, self.phase().blocks_os());
                (staged, RefusedReason::Storage)
            })
    }
}

/// Reports a refusal of the package `app` in `status`, unless an update is
/// `under_way` (the phase, read by the caller before it locked the status):
/// then the status keeps showing that update, Trial from the moment its
/// install starts, and the Tray app waits for it. A refusal is hidden only
/// behind a status that shows the update: hidden behind Receiving, it would
/// look like an accepted Begin (ADR-0009).
fn show_refusal(
    status: &mut UpdateStatus,
    under_way: bool,
    reason: RefusedReason,
    app: Option<PackageIdentity>,
) {
    if under_way {
        tracing::warn!(
            ?reason,
            ?app,
            "App update refused; another one is under way"
        );
        return;
    }
    tracing::warn!(?reason, ?app, "App update refused");
    status.app_update = AppUpdateState::Refused { reason, app };
}

/// Which Device app the package with `manifest` carries.
fn identity_of(manifest: &Manifest) -> PackageIdentity {
    PackageIdentity {
        version: manifest.version,
        sha256: manifest.payload_sha256,
    }
}

fn refused_for(error: &VerifyError) -> RefusedReason {
    match error {
        VerifyError::Signature(error) => (*error).into(),
        VerifyError::TooLarge { .. } => RefusedReason::TooLarge,
        VerifyError::Stream(error) => (*error).into(),
    }
}

/// Runs `work` off the Device daemon's thread.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)
}

fn remove_staged(path: &std::path::Path) {
    if let Err(error) = std::fs::remove_file(path)
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(%error, path = %path.display(), "cannot remove a staged package");
    }
}
