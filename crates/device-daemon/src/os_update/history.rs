//! What the Device daemon keeps about OS updates across reboots, also across
//! a fall back to the other Slot: the `state` file on the data partition,
//! which both Slots share ([`OsHistory`]). Which Slot boots and which one is
//! on trial is not here but in the boot environment
//! ([`boot_vars`](super::boot_vars)), which U-Boot reads.

use protocol::{FallbackReason, OsUpdateState, PackageIdentity, Sha256Hash};
use serde::{Deserialize, Serialize};

/// The first byte of the `state` file: the format of what follows. A later
/// format gets the next number, and this one stays readable.
const FORMAT: u8 = 1;

/// What the Device daemon keeps about OS updates.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OsHistory {
    /// Where the last OS update has got to, reported while no other is under
    /// way.
    pub(crate) outcome: OsUpdateState,
    /// TinyThing OS packages that fell back; refused from then on.
    pub(crate) failed: Vec<FailedOs>,
}

/// A TinyThing OS package that fell back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FailedOs {
    pub(crate) os: PackageIdentity,
    pub(crate) reason: FallbackReason,
}

/// A `state` file that is not one this Device daemon can read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum HistoryError {
    /// Empty, or a format this Device daemon does not know (`None`: empty).
    #[error("an OS state of unknown format {0:?}")]
    Format(Option<u8>),
    /// The format byte is right, what follows is not.
    #[error("a damaged OS state: {0}")]
    Damaged(String),
}

impl OsHistory {
    pub(crate) fn failed_before(&self, sha256: Sha256Hash) -> bool {
        self.failed.iter().any(|failed| failed.os.sha256 == sha256)
    }

    /// The OS update the outcome says is under way: written and switched to
    /// (Installed), or booted and on trial.
    pub(crate) fn in_flight(&self) -> Option<PackageIdentity> {
        match self.outcome {
            OsUpdateState::Installed { os } | OsUpdateState::Trial { os } => Some(os),
            _ => None,
        }
    }

    /// `os` is written and switched to; the Device reboots into it.
    #[must_use]
    pub(crate) fn installed(&self, os: PackageIdentity) -> Self {
        self.with_outcome(OsUpdateState::Installed { os })
    }

    /// The Device booted `os` on trial.
    #[must_use]
    pub(crate) fn on_trial(&self, os: PackageIdentity) -> Self {
        self.with_outcome(OsUpdateState::Trial { os })
    }

    /// `os` is Confirmed: kept, and no longer counted as failed.
    #[must_use]
    pub(crate) fn confirmed(&self, os: PackageIdentity) -> Self {
        let mut next = self.with_outcome(OsUpdateState::Confirmed { os });
        next.failed.retain(|failed| failed.os.sha256 != os.sha256);
        next
    }

    /// `os` fell back for `reason`; recorded as failed unless the boot
    /// environment was reset (`os` was not judged).
    #[must_use]
    pub(crate) fn fell_back(&self, os: PackageIdentity, reason: FallbackReason) -> Self {
        let mut next = self.with_outcome(OsUpdateState::FellBack { os, reason });
        if reason != FallbackReason::BootEnvReset && !self.failed_before(os.sha256) {
            next.failed.push(FailedOs { os, reason });
        }
        next
    }

    /// The reason `os` fell back for, if the outcome already says it did.
    pub(crate) fn fell_back_for(&self, os: PackageIdentity) -> Option<FallbackReason> {
        match self.outcome {
            OsUpdateState::FellBack { os: fell, reason } if fell.sha256 == os.sha256 => {
                Some(reason)
            }
            _ => None,
        }
    }

    #[must_use]
    fn with_outcome(&self, outcome: OsUpdateState) -> Self {
        Self {
            outcome,
            ..self.clone()
        }
    }

    /// The `state` file's bytes: [`FORMAT`], then the history (postcard).
    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = vec![FORMAT];
        // Plain data; postcard fails only on types it cannot encode.
        bytes.extend(postcard::to_stdvec(self).unwrap_or_default());
        bytes
    }

    /// Reads a `state` file's bytes.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<Self, HistoryError> {
        match bytes.split_first() {
            Some((&FORMAT, rest)) => match postcard::take_from_bytes::<Self>(rest) {
                Ok((history, [])) => Ok(history),
                Ok((_, extra)) => Err(HistoryError::Damaged(format!(
                    "{} bytes after the OS state",
                    extra.len()
                ))),
                Err(error) => Err(HistoryError::Damaged(error.to_string())),
            },
            Some((&format, _)) => Err(HistoryError::Format(Some(format))),
            None => Err(HistoryError::Format(None)),
        }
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
            .installed(os(1))
            .fell_back(os(1), FallbackReason::AppUnhealthy)
            .fell_back(os(1), FallbackReason::NeverConfirmed);

        assert_eq!(
            history.failed,
            [FailedOs {
                os: os(1),
                reason: FallbackReason::AppUnhealthy
            }]
        );
        assert_eq!(
            history.outcome,
            OsUpdateState::FellBack {
                os: os(1),
                reason: FallbackReason::NeverConfirmed
            }
        );
    }

    #[test]
    fn a_reset_boot_environment_is_not_counted_against_the_os() {
        let history = OsHistory::default().fell_back(os(1), FallbackReason::BootEnvReset);

        assert!(!history.failed_before(os(1).sha256));
        assert_eq!(
            history.fell_back_for(os(1)),
            Some(FallbackReason::BootEnvReset)
        );
    }

    #[test]
    fn a_confirm_keeps_the_os_and_forgets_it_failed() {
        let history = OsHistory::default()
            .fell_back(os(1), FallbackReason::AppUnhealthy)
            .fell_back(os(2), FallbackReason::AppUnhealthy)
            .on_trial(os(1))
            .confirmed(os(1));

        assert!(!history.failed_before(os(1).sha256));
        assert!(history.failed_before(os(2).sha256));
        assert_eq!(history.outcome, OsUpdateState::Confirmed { os: os(1) });
        assert_eq!(history.in_flight(), None);
    }

    #[test]
    fn installed_and_on_trial_are_in_flight() {
        assert_eq!(
            OsHistory::default().installed(os(1)).in_flight(),
            Some(os(1))
        );
        assert_eq!(
            OsHistory::default().on_trial(os(1)).in_flight(),
            Some(os(1))
        );
        assert_eq!(OsHistory::default().in_flight(), None);
    }

    #[test]
    fn a_history_reads_back_as_written_and_starts_with_its_format() {
        let history = OsHistory::default()
            .fell_back(os(1), FallbackReason::NeverConfirmed)
            .installed(os(2));

        let bytes = history.to_bytes();

        assert_eq!(bytes[0], FORMAT);
        assert_eq!(OsHistory::from_bytes(&bytes), Ok(history));
    }

    #[test]
    fn a_damaged_or_foreign_history_is_unreadable() {
        let bytes = OsHistory::default().installed(os(1)).to_bytes();

        assert!(OsHistory::from_bytes(&bytes[..bytes.len() - 1]).is_err());
        assert!(OsHistory::from_bytes(&[bytes.as_slice(), &[0]].concat()).is_err());
        assert_eq!(OsHistory::from_bytes(&[]), Err(HistoryError::Format(None)));
        assert_eq!(
            OsHistory::from_bytes(&[2, 0, 0]),
            Err(HistoryError::Format(Some(2)))
        );
    }
}
