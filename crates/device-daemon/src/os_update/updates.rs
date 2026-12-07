//! [`OsUpdates`]: the handle each Tray app connection uses to check a
//! BeginOs and to write what follows into the inactive Slot, and that the
//! runner keeps up to date ([`Phase`], the history, the status).

use super::boot_env::BootEnv;
use super::history::{HistoryFile, OsHistory};
use super::rebooter::Rebooter;
use super::runner::Runner;
use super::slots::{Booted, Inactive, SlotDevices};
use super::steps::Change;
use crate::update_kinds::{self, UnderWay, UpdateKind};
use os_package::{OsManifest, OsVerifier, OsVerifyError, PartitionSizes, SignedOsManifest};
use protocol::{
    DeviceStatus, OsUpdateState, PackageIdentity, RefusedReason, Sha256Hash, UpdateStatus,
};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::{mpsc, watch};

/// How OS updates are applied on this Device.
#[derive(Debug, Clone)]
pub struct OsUpdateConfig {
    /// The Slots' partitions and how to tell which one booted.
    pub slots: SlotDevices,
    /// U-Boot's boot environment.
    pub boot_env: Arc<dyn BootEnv>,
    /// The folder of the OS update history (`state`), on the data partition
    /// both Slots share: `/var/lib/tinything/os` on the Device.
    pub history_folder: PathBuf,
    /// The keys packages must be signed with (the Device update keys, the
    /// same as for App updates); none refuses every package.
    pub trusted_keys: os_package::TrustedKeys,
    /// Reboots the Device once it has switched Slots.
    pub rebooter: Arc<dyn Rebooter>,
    /// The booted TinyThing OS's os-release file (`/etc/os-release` on the
    /// Device): its `VERSION_ID` is the OS version the status reports.
    pub os_release: PathBuf,
}

/// How far OS updates are. The runner publishes it; a BeginOs is checked
/// against it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Getting ready at start: a Begin waits for it (and one checked
    /// meanwhile all the same is refused as busy).
    Opening,
    /// Which Slot booted cannot be told, or its partitions cannot be used:
    /// every OS update is refused as unsupported, as without OS updates.
    Unavailable,
    /// Nothing under way: a package may begin.
    Idle,
    /// A package arrived whole; it is read back and switched to (the status
    /// shows it Installed already).
    Installing,
    /// The boot environment boots another Slot next: only the reboot is
    /// left.
    RebootPending,
    /// The booted Slot is on trial, not Confirmed yet: the Confirm rule runs.
    Trial,
}

impl Phase {
    /// An update is under way whose state the status shows: a refusal of
    /// another package does not replace it (ADR-0009).
    fn under_way(self) -> bool {
        matches!(self, Self::Installing | Self::RebootPending | Self::Trial)
    }

    /// An App update's Begin is refused as busy ([`UnderWay`]).
    fn blocks_app(self) -> bool {
        matches!(
            self,
            Self::Opening | Self::Installing | Self::RebootPending | Self::Trial
        )
    }
}

/// What a BeginOs is checked against, as the runner last published it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Gate {
    pub(crate) phase: Phase,
    /// The Slot that booted; known once the phase has left Opening, unless
    /// it is Unavailable.
    pub(crate) booted: Option<Booted>,
    /// The inactive Slot's partition sizes, what a package's images must fit.
    pub(crate) sizes: Option<PartitionSizes>,
    /// The packages that fell back (by [`OsManifest::identity_sha256`]).
    pub(crate) failed: Vec<Sha256Hash>,
}

/// OS updates of one Device daemon (see the [module docs](super)); cheap to
/// clone.
#[derive(Debug, Clone)]
pub struct OsUpdates {
    pub(super) inner: Arc<Inner>,
}

#[derive(Debug)]
pub(super) struct Inner {
    trusted_keys: os_package::TrustedKeys,
    pub(super) slots: SlotDevices,
    pub(super) boot_env: Arc<dyn BootEnv>,
    pub(super) os_release: PathBuf,
    history_file: HistoryFile,
    /// The history as last saved (or about to be: a change that failed
    /// leaves it as it was, and is applied again). Locked only off the
    /// Device daemon's thread, around a whole step.
    history: Mutex<OsHistory>,
    /// The Device status; OS updates own its `slot`, `os` and `os_update`.
    status: watch::Sender<DeviceStatus>,
    gate: watch::Sender<Gate>,
    /// Counts Begins, so an abandoned transfer resets only its own status.
    generation: AtomicU64,
    /// Held by every write into a Slot's partitions, so a write left running
    /// by a transfer that was abandoned ends before another transfer opens
    /// them.
    pub(super) writing: Arc<Mutex<()>>,
    /// Packages written whole, to the runner.
    written: mpsc::UnboundedSender<Written>,
    /// Whether an App or an OS update is under way: each refuses the other.
    under_way: UnderWay,
}

/// A package written whole into `slot` and checked as it arrived; the
/// runner reads it back, switches to it and reboots.
#[derive(Debug)]
pub(crate) struct Written {
    pub(crate) manifest: OsManifest,
    pub(crate) slot: Inactive,
}

/// A transfer the checks let begin.
#[derive(Debug)]
pub(crate) struct Begun {
    pub(crate) verifier: OsVerifier,
    pub(crate) os: PackageIdentity,
    pub(crate) slot: Inactive,
    pub(crate) generation: u64,
}

impl OsUpdates {
    /// OS updates as `config` says, reporting in `status`; the runner gets
    /// them ready once it runs.
    pub(crate) fn new(
        config: OsUpdateConfig,
        status: watch::Sender<DeviceStatus>,
        under_way: UnderWay,
    ) -> (Self, Runner) {
        let (written, received) = mpsc::unbounded_channel();
        under_way.set(UpdateKind::Os, Phase::Opening.blocks_app());
        let updates = Self {
            inner: Arc::new(Inner {
                trusted_keys: config.trusted_keys,
                slots: config.slots,
                boot_env: config.boot_env,
                os_release: config.os_release,
                history_file: HistoryFile::in_folder(&config.history_folder),
                history: Mutex::default(),
                status,
                gate: watch::Sender::new(Gate {
                    phase: Phase::Opening,
                    booted: None,
                    sizes: None,
                    failed: Vec::new(),
                }),
                generation: AtomicU64::new(0),
                writing: Arc::default(),
                written,
                under_way,
            }),
        };
        let runner = Runner::new(updates.clone(), config.rebooter, received);
        (updates, runner)
    }

    /// Waits until OS updates are ready, or known to be unavailable.
    pub async fn opened(&self) {
        let mut gate = self.inner.gate.subscribe();
        // The sender lives as long as `self`.
        let _ = gate.wait_for(|gate| gate.phase != Phase::Opening).await;
    }

    pub(crate) fn gate(&self) -> Gate {
        self.inner.gate.borrow().clone()
    }

    /// Publishes `change` to the gate, and whether App updates must wait.
    pub(crate) fn publish(&self, change: impl FnOnce(&mut Gate)) {
        self.inner.gate.send_modify(change);
        let phase = self.inner.gate.borrow().phase;
        self.inner.under_way.set(UpdateKind::Os, phase.blocks_app());
    }

    pub(crate) fn set_status(&self, change: impl FnOnce(&mut UpdateStatus)) {
        update_kinds::set_status(&self.inner.status, change);
    }

    pub(crate) fn history(&self) -> OsHistory {
        lock(&self.inner.history).clone()
    }

    /// Reads the history from its file, retried by the caller on an error.
    /// Blocks.
    pub(crate) fn load_history(&self) -> io::Result<OsHistory> {
        let loaded = self.inner.history_file.load()?;
        *lock(&self.inner.history) = loaded.clone();
        let failed = failed_hashes(&loaded);
        self.publish(|gate| gate.failed = failed);
        Ok(loaded)
    }

    /// Takes one step: `step` gets the history and returns its change, which
    /// is applied ([`Change::apply`]); the history from now on. Blocks for
    /// as long as the history's save and the boot environment's write take:
    /// call it off the Device daemon's thread. Locked throughout, so no two
    /// steps interleave; a step left running by a task that was dropped
    /// still finishes, and updates the history it changed.
    pub(crate) fn take_step(
        &self,
        step: impl FnOnce(&OsHistory) -> Change,
    ) -> io::Result<OsHistory> {
        let mut history = lock(&self.inner.history);
        let change = step(&history);
        let file = &self.inner.history_file;
        let next = change.apply(|history| file.save(history), &*self.inner.boot_env)?;
        *history = next.clone();
        let failed = failed_hashes(&next);
        self.publish(|gate| gate.failed = failed);
        Ok(next)
    }

    /// Checks the head of a package at its BeginOs (everything that can be
    /// known before the payload) and answers it: Receiving, or a refusal
    /// that names the package once its signature is checked.
    pub(crate) fn begin(&self, head: &[u8]) -> Option<Begun> {
        let gate = self.gate();
        let checked = check_head(
            head,
            &self.inner.trusted_keys,
            &gate,
            self.inner.under_way.is(UpdateKind::App),
        );
        match checked {
            Ok((verifier, slot)) => {
                let manifest = verifier.manifest();
                let os = identity_of(manifest);
                tracing::info!(version = %os.version, sha256 = %os.sha256, slot = %slot.slot(), "receiving a TinyThing OS");
                let generation = self.inner.generation.fetch_add(1, Ordering::SeqCst) + 1;
                update_kinds::answer_begin(&self.inner.status, |status| {
                    status.os_update = OsUpdateState::Receiving;
                });
                Some(Begun {
                    verifier,
                    os,
                    slot,
                    generation,
                })
            }
            Err((reason, os)) => {
                let under_way = gate.phase.under_way();
                update_kinds::answer_begin(&self.inner.status, |status| {
                    show_refusal(status, under_way, reason, os);
                });
                None
            }
        }
    }

    /// Reports a refusal of the package `os` (`None` when its head's
    /// signature was not checked), except while an update is under way: its
    /// state stays in the status.
    pub(crate) fn refuse(&self, reason: RefusedReason, os: Option<PackageIdentity>) {
        let under_way = self.gate().phase.under_way();
        self.set_status(|status| show_refusal(status, under_way, reason, os));
    }

    /// The transfer `generation` was abandoned (a new Begin, the connection
    /// ended): the status shows the last OS update's outcome again, unless
    /// something newer has happened since.
    pub(crate) fn abandon(&self, generation: u64) {
        if self.inner.generation.load(Ordering::SeqCst) != generation {
            return;
        }
        tracing::info!("OS update abandoned");
        let outcome = self.history().outcome.status();
        self.set_status(|status| {
            if status.os_update == OsUpdateState::Receiving {
                status.os_update = outcome;
            }
        });
    }

    /// A package arrived whole and checked: hands it to the runner, which
    /// reads it back, switches to it and reboots. Installed from now on.
    /// Refused as a storage failure when there is no runner (any more).
    pub(crate) fn written(&self, written: Written) -> Result<(), RefusedReason> {
        let os = identity_of(&written.manifest);
        self.publish(|gate| gate.phase = Phase::Installing);
        self.set_status(|status| status.os_update = OsUpdateState::Installed { os });
        self.inner.written.send(written).map_err(|_| {
            self.publish(|gate| gate.phase = Phase::Idle);
            RefusedReason::Storage
        })
    }
}

/// Checks a BeginOs's `head` against what the runner published (`gate`) and
/// whether an App update is under way (`app_under_way`): the verifier for its
/// payload and the Slot to write it into, or why it is refused and, once its
/// signature is checked, the package refused.
pub(crate) fn check_head(
    head: &[u8],
    trusted: &os_package::TrustedKeys,
    gate: &Gate,
    app_under_way: bool,
) -> Result<(OsVerifier, Inactive), (RefusedReason, Option<PackageIdentity>)> {
    let (Some(booted), Some(sizes)) = (gate.booted, gate.sizes) else {
        return Err((
            if gate.phase == Phase::Opening {
                RefusedReason::Busy
            } else {
                RefusedReason::Unsupported
            },
            None,
        ));
    };
    if gate.phase == Phase::Unavailable {
        return Err((RefusedReason::Unsupported, None));
    }
    let signed = SignedOsManifest::from_bytes(head).map_err(|error| {
        tracing::info!(%error, "not a TinyThing OS package head");
        (RefusedReason::Malformed, None)
    })?;
    let verifier = OsVerifier::begin(&signed, trusted, sizes).map_err(|error| {
        tracing::info!(%error, "TinyThing OS package refused");
        // Everything but the signature is found after it is checked.
        let os =
            (!matches!(error, OsVerifyError::Signature(_))).then(|| identity_of(signed.manifest()));
        (refused_for(&error), os)
    })?;
    let os = Some(identity_of(verifier.manifest()));
    if gate.phase != Phase::Idle || app_under_way {
        return Err((RefusedReason::Busy, os));
    }
    if gate.failed.contains(&verifier.manifest().identity_sha256()) {
        return Err((RefusedReason::FailedBefore, os));
    }
    Ok((verifier, booted.inactive()))
}

/// Reports a refusal of the package `os` in `status`, unless an update is
/// `under_way`: then the status keeps showing it (ADR-0009).
fn show_refusal(
    status: &mut UpdateStatus,
    under_way: bool,
    reason: RefusedReason,
    os: Option<PackageIdentity>,
) {
    if under_way {
        tracing::warn!(?reason, ?os, "OS update refused; another one is under way");
        return;
    }
    tracing::warn!(?reason, ?os, "OS update refused");
    status.os_update = OsUpdateState::Refused { reason, os };
}

/// Which TinyThing OS the package with `manifest` carries.
pub(crate) fn identity_of(manifest: &OsManifest) -> PackageIdentity {
    PackageIdentity {
        version: manifest.version,
        sha256: manifest.identity_sha256(),
    }
}

pub(crate) fn refused_for(error: &OsVerifyError) -> RefusedReason {
    match error {
        OsVerifyError::Signature(error) => (*error).into(),
        OsVerifyError::WrongHardware { .. } => RefusedReason::WrongTarget,
        OsVerifyError::EmptyPart { .. } => RefusedReason::Malformed,
        OsVerifyError::PartTooLarge { .. } => RefusedReason::TooLarge,
        OsVerifyError::Stream { error, .. } => (*error).into(),
    }
}

fn failed_hashes(history: &OsHistory) -> Vec<Sha256Hash> {
    history
        .failed
        .iter()
        .map(|failed| failed.os.sha256)
        .collect()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::os_update::slots::Booted;
    use os_package::{SigningKey, TrustedKeys};
    use protocol::{FallbackReason, Slot, SoftwareVersion};

    const KEY: [u8; 32] = [7; 32];

    fn head() -> Vec<u8> {
        let package = os_package::build(
            SoftwareVersion::new(0, 2, 0),
            &[1; 4096],
            &[2; 8192],
            &SigningKey::from_bytes(&KEY),
        )
        .unwrap();
        package.signed_manifest().to_bytes()
    }

    fn trusted() -> TrustedKeys {
        TrustedKeys::from_keys([SigningKey::from_bytes(&KEY).verifying_key()])
    }

    fn gate(phase: Phase) -> Gate {
        Gate {
            phase,
            booted: Some(Booted::assume(Slot::A)),
            sizes: Some(PartitionSizes {
                boot: 64 * 1024,
                root: 64 * 1024,
            }),
            failed: Vec::new(),
        }
    }

    fn os() -> PackageIdentity {
        let head = head();
        identity_of(SignedOsManifest::from_bytes(&head).unwrap().manifest())
    }

    #[test]
    fn a_good_head_is_written_into_the_slot_not_booted() {
        let (verifier, slot) = check_head(&head(), &trusted(), &gate(Phase::Idle), false).unwrap();

        assert_eq!(slot.slot(), Slot::B);
        assert_eq!(identity_of(verifier.manifest()), os());
    }

    #[test]
    fn a_package_that_fell_back_is_refused_as_failed_before() {
        let mut gate = gate(Phase::Idle);
        let history = OsHistory::default().fell_back(os(), Slot::B, FallbackReason::AppUnhealthy);
        gate.failed = failed_hashes(&history);

        let refused = check_head(&head(), &trusted(), &gate, false).unwrap_err();

        assert_eq!(refused, (RefusedReason::FailedBefore, Some(os())));
    }

    #[test]
    fn a_begin_is_busy_while_anything_is_under_way() {
        for phase in [Phase::Installing, Phase::RebootPending, Phase::Trial] {
            let refused = check_head(&head(), &trusted(), &gate(phase), false).unwrap_err();
            assert_eq!(refused, (RefusedReason::Busy, Some(os())), "{phase:?}");
        }
        let refused = check_head(&head(), &trusted(), &gate(Phase::Idle), true).unwrap_err();
        assert_eq!(refused, (RefusedReason::Busy, Some(os())));
    }

    #[test]
    fn before_the_booted_slot_is_known_a_begin_is_busy_and_without_it_unsupported() {
        let mut opening = gate(Phase::Opening);
        opening.booted = None;
        let mut unavailable = gate(Phase::Unavailable);
        unavailable.booted = None;

        assert_eq!(
            check_head(&head(), &trusted(), &opening, false).unwrap_err(),
            (RefusedReason::Busy, None)
        );
        assert_eq!(
            check_head(&head(), &trusted(), &unavailable, false).unwrap_err(),
            (RefusedReason::Unsupported, None)
        );
    }

    #[test]
    fn opening_or_unavailable_take_no_package_and_only_idle_lets_one_begin() {
        assert!(check_head(&head(), &trusted(), &gate(Phase::Idle), false).is_ok());
        assert_eq!(
            check_head(&head(), &trusted(), &gate(Phase::Unavailable), false).unwrap_err(),
            (RefusedReason::Unsupported, None)
        );
        assert_eq!(
            check_head(&head(), &trusted(), &gate(Phase::Opening), false).unwrap_err(),
            (RefusedReason::Busy, Some(os()))
        );
    }
}
