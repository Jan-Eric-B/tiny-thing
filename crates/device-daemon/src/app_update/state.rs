//! What the Device daemon keeps about App updates across restarts and
//! reboots: the `state` file ([`UpdateState`]), the one source of truth for
//! which Device app the `current` and `previous` links name. Each step of an
//! App update is a pure change of it here; the disk follows the state
//! (`disk::reconcile`), never the other way round.

use protocol::{AppUpdateState, PackageIdentity, RollbackReason, Sha256Hash};
use serde::{Deserialize, Serialize};

/// The first byte of the `state` file: the format of what follows. The
/// `state` written before there was one began with 0 or 1 (whether a trial
/// was under way), so it is read as unreadable, never taken for this format.
/// A later format gets the next number, and this one stays readable.
const FORMAT: u8 = 2;

/// What the Device daemon keeps about App updates.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UpdateState {
    /// The Device app `current` names; `None`: the built-in copy runs.
    pub(crate) current: Option<Installed>,
    /// The Device app `previous` names, which a rollback goes back to;
    /// `None`: the built-in copy.
    pub(crate) previous: Option<PackageIdentity>,
    /// Device apps that failed their trial; refused from then on.
    pub(crate) failed: Vec<FailedApp>,
    /// The outcome to report while no update is under way: Idle, or the last
    /// rollback.
    pub(crate) outcome: AppUpdateState,
    /// The Device app must be started again: a rollback switched the links,
    /// and the Device daemon has not yet asked systemd to start the Device
    /// app they name. Else a Device daemon that stops in between would
    /// leave the failed Device app running (one that never draws runs on).
    pub(crate) restart: bool,
}

/// A Device app an App update installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Installed {
    pub(crate) app: PackageIdentity,
    /// While it is on trial: how often the Device daemon stopped (restart,
    /// reboot) during the trial. `None` once it was kept.
    pub(crate) trial: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FailedApp {
    pub(crate) app: PackageIdentity,
    pub(crate) reason: RollbackReason,
    /// The newest Crash report of the Device app when it was rolled back.
    pub(crate) crash_report: Option<String>,
}

/// A `state` file that is not one this Device daemon can read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum StateError {
    /// Empty, or a format this Device daemon does not know (`None`: empty).
    #[error("a state of unknown format {0:?}")]
    Format(Option<u8>),
    /// The format byte is right, what follows is not.
    #[error("a damaged state: {0}")]
    Damaged(String),
}

impl UpdateState {
    pub(crate) fn failed_before(&self, sha256: Sha256Hash) -> bool {
        self.failed.iter().any(|failed| failed.app.sha256 == sha256)
    }

    /// The hashes of the Device apps that failed their trial.
    pub(crate) fn failed_hashes(&self) -> Vec<Sha256Hash> {
        self.failed.iter().map(|failed| failed.app.sha256).collect()
    }

    /// The Device app on trial, if one is.
    pub(crate) fn on_trial(&self) -> Option<PackageIdentity> {
        self.current
            .filter(|current| current.trial.is_some())
            .map(|current| current.app)
    }

    /// How often the trial under way was interrupted; `None` without one.
    pub(crate) fn interruptions(&self) -> Option<u8> {
        self.current.and_then(|current| current.trial)
    }

    /// `app` installed and put on trial: the Device app current so far is
    /// the one to go back to.
    #[must_use]
    pub(crate) fn installed(&self, app: PackageIdentity) -> Self {
        let mut next = self.clone();
        let current = self.current.map(|current| current.app);
        if current.is_none_or(|current| current.sha256 != app.sha256) {
            next.previous = current;
        }
        next.current = Some(Installed {
            app,
            trial: Some(0),
        });
        next.outcome = AppUpdateState::Idle;
        next
    }

    /// The Device app on trial passed it: kept.
    #[must_use]
    pub(crate) fn passed(&self) -> Self {
        let mut next = self.clone();
        if let Some(current) = next.current.as_mut() {
            current.trial = None;
        }
        next.outcome = AppUpdateState::Idle;
        next
    }

    /// The Device daemon started while a Device app was on trial: one more
    /// interruption.
    #[must_use]
    pub(crate) fn interrupted(&self) -> Self {
        let mut next = self.clone();
        if let Some(trial) = next
            .current
            .as_mut()
            .and_then(|current| current.trial.as_mut())
        {
            *trial = trial.saturating_add(1);
        }
        next
    }

    /// The Device app on trial failed for `reason`: recorded as failed, and
    /// back to the one before it (the built-in copy after that). Unchanged
    /// when no Device app is on trial.
    #[must_use]
    pub(crate) fn rolled_back(&self, reason: RollbackReason, crash_report: Option<String>) -> Self {
        let Some(app) = self.on_trial() else {
            return self.clone();
        };
        let mut next = self.clone();
        if !next.failed_before(app.sha256) {
            next.failed.push(FailedApp {
                app,
                reason,
                crash_report,
            });
        }
        next.outcome = AppUpdateState::RolledBack { app, reason };
        next.current = self.previous.map(|app| Installed { app, trial: None });
        next.previous = None;
        next.restart = true;
        next
    }

    /// The Device daemon asked for the Device app to be started again.
    #[must_use]
    pub(crate) fn restarted(&self) -> Self {
        Self {
            restart: false,
            ..self.clone()
        }
    }

    /// The `state` file's bytes: [`FORMAT`], then the state (postcard).
    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = vec![FORMAT];
        // Plain data; postcard fails only on types it cannot encode.
        bytes.extend(postcard::to_stdvec(self).unwrap_or_default());
        bytes
    }

    /// Reads a `state` file's bytes.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<Self, StateError> {
        match bytes.split_first() {
            Some((&FORMAT, rest)) => match postcard::take_from_bytes::<Self>(rest) {
                Ok((state, [])) => Ok(state),
                Ok((_, extra)) => Err(StateError::Damaged(format!(
                    "{} bytes after the state",
                    extra.len()
                ))),
                Err(error) => Err(StateError::Damaged(error.to_string())),
            },
            Some((&format, _)) => Err(StateError::Format(Some(format))),
            None => Err(StateError::Format(None)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::SoftwareVersion;

    fn app(byte: u8) -> PackageIdentity {
        PackageIdentity {
            version: SoftwareVersion::new(0, 1, 0),
            sha256: Sha256Hash([byte; 32]),
        }
    }

    fn kept(app: PackageIdentity) -> Option<Installed> {
        Some(Installed { app, trial: None })
    }

    #[test]
    fn installing_over_the_built_in_copy_puts_the_new_app_on_trial_with_the_built_in_copy_behind_it()
     {
        let next = UpdateState::default().installed(app(1));

        assert_eq!(
            next.current,
            Some(Installed {
                app: app(1),
                trial: Some(0)
            })
        );
        assert_eq!(next.previous, None);
        assert_eq!(next.on_trial(), Some(app(1)));
    }

    #[test]
    fn installing_over_a_kept_app_makes_it_the_one_to_go_back_to() {
        let state = UpdateState {
            current: kept(app(1)),
            previous: Some(app(9)),
            outcome: AppUpdateState::RolledBack {
                app: app(8),
                reason: RollbackReason::Crashed,
            },
            ..UpdateState::default()
        };

        let next = state.installed(app(2));

        assert_eq!(next.previous, Some(app(1)));
        assert_eq!(next.on_trial(), Some(app(2)));
        assert_eq!(next.outcome, AppUpdateState::Idle);
    }

    #[test]
    fn a_passed_trial_keeps_the_app() {
        let next = UpdateState::default().installed(app(1)).passed();

        assert_eq!(next.current, kept(app(1)));
        assert_eq!(next.on_trial(), None);
        assert_eq!(next.outcome, AppUpdateState::Idle);
    }

    #[test]
    fn a_rollback_records_the_failed_app_and_goes_back_one_step() {
        let state = UpdateState {
            current: kept(app(1)),
            ..UpdateState::default()
        }
        .installed(app(2));

        let next = state.rolled_back(RollbackReason::Crashed, Some("report".to_owned()));

        assert_eq!(next.current, kept(app(1)));
        assert_eq!(next.previous, None);
        assert!(next.failed_before(app(2).sha256));
        assert_eq!(next.failed[0].crash_report.as_deref(), Some("report"));
        assert_eq!(
            next.outcome,
            AppUpdateState::RolledBack {
                app: app(2),
                reason: RollbackReason::Crashed
            }
        );
        assert!(next.restart);
        assert!(!next.restarted().restart);
        // The step after that is the built-in copy.
        let again = next
            .installed(app(3))
            .rolled_back(RollbackReason::Crashed, None);
        assert_eq!(again.current, kept(app(1)));
    }

    #[test]
    fn without_a_trial_a_rollback_changes_nothing() {
        let state = UpdateState {
            current: kept(app(1)),
            previous: Some(app(9)),
            ..UpdateState::default()
        };

        assert_eq!(state.rolled_back(RollbackReason::Crashed, None), state);
    }

    #[test]
    fn interruptions_are_counted_only_during_a_trial() {
        let state = UpdateState::default().installed(app(1));

        assert_eq!(state.interrupted().interrupted().interruptions(), Some(2));
        assert_eq!(state.passed().interrupted().interruptions(), None);
    }

    #[test]
    fn a_state_reads_back_as_written_and_starts_with_its_format() {
        let state = UpdateState::default()
            .installed(app(1))
            .rolled_back(RollbackReason::NeverHealthy, None)
            .installed(app(2));

        let bytes = state.to_bytes();

        assert_eq!(bytes[0], FORMAT);
        assert_eq!(UpdateState::from_bytes(&bytes), Ok(state));
    }

    #[test]
    fn a_state_written_before_there_was_a_format_byte_is_unreadable() {
        // No trial, no failed apps, Idle; and one with a trial under way.
        for old in [&[0_u8, 0, 0][..], &[1, 0, 1, 0, 7, 0]] {
            assert_eq!(
                UpdateState::from_bytes(old),
                Err(StateError::Format(Some(old[0])))
            );
        }
    }

    #[test]
    fn a_damaged_state_is_unreadable() {
        let bytes = UpdateState::default().installed(app(1)).to_bytes();

        assert!(UpdateState::from_bytes(&bytes[..bytes.len() - 1]).is_err());
        assert!(UpdateState::from_bytes(&[bytes.as_slice(), &[0]].concat()).is_err());
        assert_eq!(UpdateState::from_bytes(&[]), Err(StateError::Format(None)));
    }
}
