//! What the Device daemon keeps about OS updates across reboots, also across
//! a fall back to the other Slot ([`OsHistory`]): on the data partition,
//! which both Slots share, in a [`HistoryStorage`] (the `state` file of a
//! [`HistoryFolder`] on the Device). Which Slot boots and which one is
//! on trial is not here but in the boot environment
//! ([`boot_vars`](super::boot_vars)), which U-Boot reads.
//!
//! Every step saves the history before it writes the boot environment
//! ([`Change::apply`](super::steps::Change::apply)), so the history always
//! knows at least as much as the boot environment.

use crate::persisted::{self, FormatError};
use os_package::{OsManifest, Part};
use protocol::{FallbackReason, OsUpdateState, PackageIdentity, Sha256Hash, Slot, SoftwareVersion};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

/// The first byte of the `state` file: the format of what follows. Format 1
/// kept the update channel's `OsUpdateState`, format 2 no images; neither
/// left a development Device, and both read as unreadable. A later format
/// gets the next number, and this one stays readable.
const FORMAT: u8 = 3;

/// What the Device daemon keeps about OS updates.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OsHistory {
    /// Where the last OS update has got to, reported while no other is under
    /// way.
    pub(crate) outcome: OsOutcome,
    /// The images of the package the last switch went to, as its manifest
    /// states them: what its Slot must read back as before a trial that a
    /// reset boot environment lost is put back
    /// ([`images_of`](Self::images_of)).
    pub(crate) images: Option<OsImages>,
    /// TinyThing OS packages that fell back; refused from then on.
    pub(crate) failed: Vec<FailedOs>,
}

/// The two images of a TinyThing OS package, as its manifest states them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OsImages {
    pub(crate) boot: Part,
    pub(crate) root: Part,
}

impl OsImages {
    pub(crate) fn of(manifest: &OsManifest) -> Self {
        Self {
            boot: manifest.boot,
            root: manifest.root,
        }
    }

    /// The hash that names a package of these images
    /// ([`OsManifest::identity_sha256`], which reads only them).
    pub(crate) fn identity_sha256(&self) -> Sha256Hash {
        OsManifest {
            version: SoftwareVersion::new(0, 0, 0),
            hardware: String::new(),
            boot: self.boot,
            root: self.root,
        }
        .identity_sha256()
    }
}

/// Where the last OS update has got to, with the Slot it was written into:
/// that Slot holds its TinyThing OS until the next OS update writes it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum OsOutcome {
    /// None yet (also after a history that could not be read).
    #[default]
    Idle,
    /// `os` is written into `slot` and read back; the switch to it is under
    /// way (saved before the boot environment names `slot`).
    Switching { os: PackageIdentity, slot: Slot },
    /// `slot` booted `os` on trial.
    Trial { os: PackageIdentity, slot: Slot },
    /// `os` in `slot` is Confirmed.
    Confirmed { os: PackageIdentity, slot: Slot },
    /// `os` in `slot` fell back for `reason`.
    FellBack {
        os: PackageIdentity,
        slot: Slot,
        reason: FallbackReason,
    },
}

impl OsOutcome {
    /// The last OS update's package and the Slot it was written into.
    pub(crate) fn last(self) -> Option<(PackageIdentity, Slot)> {
        match self {
            Self::Idle => None,
            Self::Switching { os, slot }
            | Self::Trial { os, slot }
            | Self::Confirmed { os, slot }
            | Self::FellBack { os, slot, .. } => Some((os, slot)),
        }
    }

    /// The outcome as the Device status reports it.
    pub(crate) fn status(self) -> OsUpdateState {
        match self {
            Self::Idle => OsUpdateState::Idle,
            Self::Switching { os, .. } => OsUpdateState::Installed { os },
            Self::Trial { os, .. } => OsUpdateState::Trial { os },
            Self::Confirmed { os, .. } => OsUpdateState::Confirmed { os },
            Self::FellBack { os, reason, .. } => OsUpdateState::FellBack { os, reason },
        }
    }
}

/// Where the history is kept: the bytes of its last save, on the data
/// partition both Slots share. On the Device [`HistoryFolder`] keeps them;
/// what they mean (their format, what an unreadable history becomes) is the
/// history's own ([`OsHistory::load`], [`OsHistory::save_to`]).
///
/// Every call blocks, on the Device for as long as the data partition takes:
/// the runner makes them off the Device daemon's thread, as it does the
/// [`BootEnv`](super::BootEnv)'s.
pub trait HistoryStorage: Send + Sync + std::fmt::Debug {
    /// The bytes last saved; `None` when none were saved yet, or they were
    /// set aside since. An error only when they cannot be read at all.
    fn read(&self) -> io::Result<Option<Vec<u8>>>;

    /// Replaces the bytes with `bytes`, on the storage when this returns.
    /// All or nothing: a power loss during it leaves the old bytes or the
    /// new ones, never a mix.
    fn save(&self, bytes: &[u8]) -> io::Result<()>;

    /// Sets the bytes aside (they do not read as a history) for a person to
    /// look at: none are read from then on, until the next save.
    fn set_aside(&self) -> io::Result<()>;
}

/// The history in the `state` file of a folder on the data partition, which
/// both Slots share (`/var/lib/tinything/os` on the Device); bytes set aside
/// go to `state.unreadable` next to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryFolder {
    state: PathBuf,
}

impl HistoryFolder {
    /// The `state` file in `folder` (made, with the folder, at the first
    /// save).
    pub fn new(folder: impl AsRef<Path>) -> Self {
        Self {
            state: folder.as_ref().join("state"),
        }
    }
}

impl HistoryStorage for HistoryFolder {
    fn read(&self) -> io::Result<Option<Vec<u8>>> {
        match std::fs::read(&self.state) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn save(&self, bytes: &[u8]) -> io::Result<()> {
        if let Some(folder) = self.state.parent() {
            std::fs::create_dir_all(folder)?;
        }
        persisted::write_replacing(&self.state, bytes)
    }

    fn set_aside(&self) -> io::Result<()> {
        std::fs::rename(&self.state, self.state.with_file_name("state.unreadable"))
    }
}

/// A TinyThing OS package that fell back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FailedOs {
    pub(crate) os: PackageIdentity,
    pub(crate) reason: FallbackReason,
}

impl OsHistory {
    pub(crate) fn failed_before(&self, sha256: Sha256Hash) -> bool {
        self.failed.iter().any(|failed| failed.os.sha256 == sha256)
    }

    /// The package the last OS update wrote into `slot`, if it was `slot`.
    pub(crate) fn last_in(&self, slot: Slot) -> Option<PackageIdentity> {
        self.outcome
            .last()
            .filter(|&(_, last)| last == slot)
            .map(|(os, _)| os)
    }

    /// The OS update under way, if the outcome says one is: switching to its
    /// Slot, or booted on trial.
    #[cfg(test)]
    pub(crate) fn in_flight(&self) -> Option<(PackageIdentity, Slot)> {
        match self.outcome {
            OsOutcome::Switching { os, slot } | OsOutcome::Trial { os, slot } => Some((os, slot)),
            _ => None,
        }
    }

    /// `os` is written into `slot`, which the boot environment is about to
    /// name.
    #[must_use]
    pub(crate) fn switching(&self, os: PackageIdentity, slot: Slot) -> Self {
        self.with_outcome(OsOutcome::Switching { os, slot })
    }

    /// The same history, with `images` those of the package the last switch
    /// went to.
    #[must_use]
    pub(crate) fn with_images(&self, images: OsImages) -> Self {
        Self {
            images: Some(images),
            ..self.clone()
        }
    }

    /// The images of `os`, if the history has them: those of the last
    /// switch, when they make up `os`.
    pub(crate) fn images_of(&self, os: PackageIdentity) -> Option<OsImages> {
        self.images
            .filter(|images| images.identity_sha256() == os.sha256)
    }

    /// `slot` booted `os` on trial.
    #[must_use]
    pub(crate) fn on_trial(&self, os: PackageIdentity, slot: Slot) -> Self {
        self.with_outcome(OsOutcome::Trial { os, slot })
    }

    /// `os` in `slot` is Confirmed: kept, and no longer counted as failed.
    #[must_use]
    pub(crate) fn confirmed(&self, os: PackageIdentity, slot: Slot) -> Self {
        let mut next = self.with_outcome(OsOutcome::Confirmed { os, slot });
        next.failed.retain(|failed| failed.os.sha256 != os.sha256);
        next
    }

    /// `os` in `slot` fell back for `reason`; recorded as failed unless the
    /// update was interrupted (`os` was not judged).
    #[must_use]
    pub(crate) fn fell_back(
        &self,
        os: PackageIdentity,
        slot: Slot,
        reason: FallbackReason,
    ) -> Self {
        let mut next = self.with_outcome(OsOutcome::FellBack { os, slot, reason });
        if reason != FallbackReason::Interrupted && !self.failed_before(os.sha256) {
            next.failed.push(FailedOs { os, reason });
        }
        next
    }

    /// `os` in `slot` fell back: for the reason the outcome already gives,
    /// else for `otherwise`. So a step cut short and taken again keeps the
    /// reason it was first taken for.
    #[must_use]
    pub(crate) fn fell_back_or(
        &self,
        os: PackageIdentity,
        slot: Slot,
        otherwise: FallbackReason,
    ) -> Self {
        let reason = self.fell_back_for(os).unwrap_or(otherwise);
        self.fell_back(os, slot, reason)
    }

    /// Nothing to report: the last OS update is no longer what runs.
    #[must_use]
    pub(crate) fn idle(&self) -> Self {
        self.with_outcome(OsOutcome::Idle)
    }

    /// The reason `os` fell back for, if the outcome already says it did.
    pub(crate) fn fell_back_for(&self, os: PackageIdentity) -> Option<FallbackReason> {
        match self.outcome {
            OsOutcome::FellBack {
                os: fell, reason, ..
            } if fell.sha256 == os.sha256 => Some(reason),
            _ => None,
        }
    }

    #[must_use]
    fn with_outcome(&self, outcome: OsOutcome) -> Self {
        Self {
            outcome,
            ..self.clone()
        }
    }

    /// The history `storage` holds: none yet when it holds no bytes, and none
    /// either when its bytes do not decode (damaged, another format), which
    /// are set aside for a person to look at. An error only when they cannot
    /// be read at all: that says nothing about the history, so read it again
    /// later.
    ///
    /// Blocks: run it off the Device daemon's thread.
    pub(crate) fn load(storage: &dyn HistoryStorage) -> io::Result<Self> {
        let Some(bytes) = storage.read()? else {
            return Ok(Self::default());
        };
        match Self::from_bytes(&bytes) {
            Ok(history) => Ok(history),
            Err(error) => {
                tracing::error!(%error, ?storage, "the OS update history cannot be read; starting a new one");
                if let Err(error) = storage.set_aside() {
                    tracing::warn!(%error, "cannot set the unreadable OS update history aside");
                }
                Ok(Self::default())
            }
        }
    }

    /// Saves the history into `storage`, on the storage when this returns.
    /// For [`Change::apply`](super::steps::Change::apply) only; blocks.
    pub(crate) fn save_to(&self, storage: &dyn HistoryStorage) -> io::Result<()> {
        storage.save(&self.to_bytes())
    }

    /// The `state` file's bytes: [`FORMAT`], then the history (postcard).
    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        persisted::encode(FORMAT, self)
    }

    /// Reads a `state` file's bytes.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<Self, FormatError> {
        persisted::decode(FORMAT, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::SoftwareVersion;

    fn os(byte: u8) -> PackageIdentity {
        PackageIdentity {
            version: SoftwareVersion::new(0, 2, 0),
            sha256: Sha256Hash([byte; 32]),
        }
    }

    #[test]
    fn a_fall_back_is_recorded_as_failed_once() {
        let history = OsHistory::default()
            .switching(os(1), Slot::B)
            .fell_back(os(1), Slot::B, FallbackReason::AppUnhealthy)
            .fell_back(os(1), Slot::B, FallbackReason::NeverConfirmed);

        assert_eq!(
            history.failed,
            [FailedOs {
                os: os(1),
                reason: FallbackReason::AppUnhealthy
            }]
        );
        assert_eq!(
            history.outcome,
            OsOutcome::FellBack {
                os: os(1),
                slot: Slot::B,
                reason: FallbackReason::NeverConfirmed
            }
        );
    }

    #[test]
    fn a_fall_back_taken_again_keeps_its_first_reason() {
        let given_up = OsHistory::default().fell_back(os(1), Slot::A, FallbackReason::AppUnhealthy);

        assert_eq!(
            given_up.fell_back_or(os(1), Slot::A, FallbackReason::NeverConfirmed),
            given_up
        );
        assert_eq!(
            OsHistory::default()
                .on_trial(os(1), Slot::A)
                .fell_back_or(os(1), Slot::A, FallbackReason::NeverConfirmed)
                .outcome,
            OsOutcome::FellBack {
                os: os(1),
                slot: Slot::A,
                reason: FallbackReason::NeverConfirmed
            }
        );
    }

    #[test]
    fn a_reset_boot_environment_is_not_counted_against_the_os() {
        let history = OsHistory::default().fell_back(os(1), Slot::A, FallbackReason::Interrupted);

        assert!(!history.failed_before(os(1).sha256));
        assert_eq!(
            history.fell_back_for(os(1)),
            Some(FallbackReason::Interrupted)
        );
    }

    #[test]
    fn a_confirm_keeps_the_os_and_forgets_it_failed() {
        let history = OsHistory::default()
            .fell_back(os(1), Slot::B, FallbackReason::AppUnhealthy)
            .fell_back(os(2), Slot::B, FallbackReason::AppUnhealthy)
            .on_trial(os(1), Slot::B)
            .confirmed(os(1), Slot::B);

        assert!(!history.failed_before(os(1).sha256));
        assert!(history.failed_before(os(2).sha256));
        assert_eq!(
            history.outcome,
            OsOutcome::Confirmed {
                os: os(1),
                slot: Slot::B
            }
        );
        assert_eq!(history.in_flight(), None);
    }

    #[test]
    fn switching_and_on_trial_are_in_flight() {
        assert_eq!(
            OsHistory::default().switching(os(1), Slot::A).in_flight(),
            Some((os(1), Slot::A))
        );
        assert_eq!(
            OsHistory::default().on_trial(os(1), Slot::B).in_flight(),
            Some((os(1), Slot::B))
        );
        assert_eq!(OsHistory::default().in_flight(), None);
    }

    #[test]
    fn the_last_update_names_its_slot_whatever_its_outcome() {
        for history in [
            OsHistory::default().switching(os(1), Slot::B),
            OsHistory::default().on_trial(os(1), Slot::B),
            OsHistory::default().confirmed(os(1), Slot::B),
            OsHistory::default().fell_back(os(1), Slot::B, FallbackReason::NeverConfirmed),
        ] {
            assert_eq!(history.last_in(Slot::B), Some(os(1)), "{history:?}");
            assert_eq!(history.last_in(Slot::A), None, "{history:?}");
        }
        assert_eq!(OsHistory::default().last_in(Slot::A), None);
    }

    #[test]
    fn the_status_reports_a_switch_as_installed() {
        let reason = FallbackReason::AppUnhealthy;
        for (outcome, status) in [
            (OsOutcome::Idle, OsUpdateState::Idle),
            (
                OsOutcome::Switching {
                    os: os(1),
                    slot: Slot::A,
                },
                OsUpdateState::Installed { os: os(1) },
            ),
            (
                OsOutcome::Trial {
                    os: os(1),
                    slot: Slot::A,
                },
                OsUpdateState::Trial { os: os(1) },
            ),
            (
                OsOutcome::Confirmed {
                    os: os(1),
                    slot: Slot::A,
                },
                OsUpdateState::Confirmed { os: os(1) },
            ),
            (
                OsOutcome::FellBack {
                    os: os(1),
                    slot: Slot::A,
                    reason,
                },
                OsUpdateState::FellBack { os: os(1), reason },
            ),
        ] {
            assert_eq!(outcome.status(), status);
        }
    }

    fn images(byte: u8) -> OsImages {
        OsImages {
            boot: Part {
                len: 4096,
                sha256: Sha256Hash([byte; 32]),
            },
            root: Part {
                len: 8192,
                sha256: Sha256Hash([byte ^ 0xff; 32]),
            },
        }
    }

    #[test]
    fn the_images_of_the_last_switch_are_known_only_for_the_package_they_make_up() {
        let os = PackageIdentity {
            version: SoftwareVersion::new(0, 2, 0),
            sha256: images(1).identity_sha256(),
        };
        let history = OsHistory::default()
            .switching(os, Slot::B)
            .with_images(images(1))
            .on_trial(os, Slot::B);

        assert_eq!(history.images_of(os), Some(images(1)));
        assert_eq!(history.images_of(self::os(1)), None);
        assert_eq!(OsHistory::default().images_of(os), None);
    }

    #[test]
    fn a_history_reads_back_as_written_and_starts_with_its_format() {
        let history = OsHistory::default()
            .fell_back(os(1), Slot::B, FallbackReason::NeverConfirmed)
            .switching(os(2), Slot::B)
            .with_images(images(2));

        let bytes = history.to_bytes();

        assert_eq!(bytes[0], FORMAT);
        assert_eq!(OsHistory::from_bytes(&bytes), Ok(history));
    }

    #[test]
    fn a_damaged_or_foreign_history_is_unreadable() {
        let bytes = OsHistory::default().switching(os(1), Slot::A).to_bytes();

        assert!(OsHistory::from_bytes(&bytes[..bytes.len() - 1]).is_err());
        assert!(OsHistory::from_bytes(&[bytes.as_slice(), &[0]].concat()).is_err());
        assert_eq!(OsHistory::from_bytes(&[]), Err(FormatError::Format(None)));
        // Format 1 (the update channel's state, before the Slots were kept).
        assert_eq!(
            OsHistory::from_bytes(&[1, 0, 0]),
            Err(FormatError::Format(Some(1)))
        );
        // Format 2 (no images).
        assert_eq!(
            OsHistory::from_bytes(&[2, 0, 0]),
            Err(FormatError::Format(Some(2)))
        );
    }

    #[test]
    fn a_history_folder_keeps_the_last_save_in_its_state_file() {
        let temp = test_support::TempFolder::new("history-folder");
        let folder = temp.path().join("os");
        let storage = HistoryFolder::new(&folder);
        assert_eq!(storage.read().unwrap(), None);
        let history = OsHistory::default().switching(os(1), Slot::B);

        history.save_to(&storage).unwrap();
        OsHistory::default()
            .on_trial(os(1), Slot::B)
            .save_to(&storage)
            .unwrap();

        let trial = OsHistory::default().on_trial(os(1), Slot::B);
        assert_eq!(
            std::fs::read(folder.join("state")).unwrap(),
            trial.to_bytes()
        );
        assert_eq!(OsHistory::load(&storage).unwrap(), trial);
    }

    #[test]
    fn an_unreadable_history_starts_a_new_one_and_is_set_aside() {
        let temp = test_support::TempFolder::new("history-unreadable");
        let storage = HistoryFolder::new(temp.path());
        std::fs::write(temp.path().join("state"), [2, 0, 0]).unwrap();

        assert_eq!(OsHistory::load(&storage).unwrap(), OsHistory::default());

        assert_eq!(storage.read().unwrap(), None);
        assert_eq!(
            std::fs::read(temp.path().join("state.unreadable")).unwrap(),
            [2, 0, 0]
        );
    }
}
