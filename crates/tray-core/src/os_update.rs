//! OS updates from the Tray app's side: whether the Device gets the
//! TinyThing OS package the Tray app offers, sending it once nothing plays,
//! and following it through the Device's reboot to its outcome.

mod bundled;
mod decision;
#[cfg(test)]
pub(crate) mod fixtures;

pub use bundled::{BundledOs, BundledOsError};
pub use decision::{OsAction, OsOrigin, Playback, decide_os};

use crate::delivery::{Answer, Sent};
use crate::update_run::{Decision, KindRun};
use protocol::{
    FallbackReason, OsUpdateState, PackageIdentity, Percent, RefusedReason, SoftwareVersion,
    UpdateStatus,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::watch;

/// How far the OS update has got, as the tray icon and the Settings window
/// show it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum OsUpdateProgress {
    /// No OS update to show: none needed, none possible, or one under way
    /// from another Tray app that is not at a stage shown here.
    #[default]
    Idle,
    /// TinyThing OS `version` is due, and goes out once nothing plays and no
    /// Device app is on its way to the Device.
    Waiting { version: SoftwareVersion },
    /// TinyThing OS `version` is being sent to the Device.
    Sending {
        version: SoftwareVersion,
        percent: Percent,
    },
    /// All of TinyThing OS `version` is sent; the Device writes it into its
    /// inactive Slot and checks it.
    Installing { version: SoftwareVersion },
    /// TinyThing OS `version` is installed and the Device restarts into it:
    /// the link drops and comes back. Stays shown until the Device reports
    /// again.
    Restarting { version: SoftwareVersion },
    /// The Device runs TinyThing OS `version` on trial and has not Confirmed
    /// it yet.
    Checking { version: SoftwareVersion },
    /// The OS update to `version` failed, and the Device runs TinyThing OS
    /// `kept` (`None` when it cannot tell).
    Failed {
        version: SoftwareVersion,
        kept: Option<SoftwareVersion>,
        reason: OsUpdateFailure,
    },
    /// The Device Confirmed TinyThing OS `version`, which this Tray app sent.
    Done { version: SoftwareVersion },
}

/// Why an OS update failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OsUpdateFailure {
    /// The Device daemon refused the package.
    Refused(RefusedReason),
    /// The new TinyThing OS was never Confirmed, and the Device booted the
    /// previous Slot again.
    FellBack(FallbackReason),
}

/// The OS updates of one [`Connection`](crate::Connection), across its
/// sessions and the Device's reboots: the package offered and the progress
/// shown. Clones share both.
#[derive(Debug, Clone)]
pub(crate) struct OsUpdates {
    bundled: Option<BundledOs>,
    progress: watch::Sender<OsUpdateProgress>,
    /// The package could not be read while it was sent: it is offered no
    /// more while the Tray app runs.
    withdrawn: Arc<AtomicBool>,
}

impl Default for OsUpdates {
    fn default() -> Self {
        Self::new(None)
    }
}

impl OsUpdates {
    pub(crate) fn new(bundled: Option<BundledOs>) -> Self {
        Self {
            bundled,
            progress: watch::Sender::new(OsUpdateProgress::Idle),
            withdrawn: Arc::default(),
        }
    }

    pub(crate) fn bundled(&self) -> Option<&BundledOs> {
        self.bundled.as_ref()
    }

    /// The package offered: the bundled one, unless it was withdrawn.
    fn offered(&self) -> Option<&BundledOs> {
        self.bundled
            .as_ref()
            .filter(|_| !self.withdrawn.load(Ordering::Relaxed))
    }

    pub(crate) fn progress(&self) -> watch::Receiver<OsUpdateProgress> {
        self.progress.subscribe()
    }

    /// The OS update of one session or update channel.
    pub(crate) fn run(&self) -> OsRun {
        OsRun {
            updates: self.clone(),
        }
    }

    fn show(&self, progress: OsUpdateProgress) {
        self.progress.send_if_modified(|shown| {
            if *shown == progress {
                return false;
            }
            tracing::debug!(?progress, "OS update");
            *shown = progress;
            true
        });
    }
}

/// The OS update over one session or update channel: whether the offered
/// package goes out ([`decide_os`]), and the progress, also across the
/// Device's reboot. The [`UpdateRun`](crate::update_run::UpdateRun) sends
/// it.
#[derive(Debug)]
pub(crate) struct OsRun {
    updates: OsUpdates,
}

impl KindRun for OsRun {
    /// Starts the offered package if [`decide_os`] says so, it may start and
    /// nothing went out over this connection yet; shows it Waiting while it
    /// is due but waits (for nothing to play, or for a Device app being
    /// sent).
    fn decide(
        &self,
        status: &UpdateStatus,
        playback: Playback,
        sent: Sent,
        may_start: bool,
    ) -> Decision {
        let Some(bundled) = self.updates.offered() else {
            self.updates.show(OsUpdateProgress::Idle);
            return Decision::Nothing;
        };
        let identity = bundled.identity();
        if sent == Sent::No {
            match decide_os(Some(&identity), status, playback, bundled.origin()) {
                OsAction::Send if may_start => {
                    tracing::info!(
                        version = %identity.version,
                        sha256 = %identity.sha256,
                        running = ?status.os,
                        path = %bundled.path().display(),
                        "sending TinyThing OS to the Device"
                    );
                    self.show_sending(Percent::MIN);
                    return Decision::Start(bundled.transfer());
                }
                OsAction::Send | OsAction::Wait => {
                    self.updates.show(OsUpdateProgress::Waiting {
                        version: identity.version,
                    });
                    return Decision::Due;
                }
                OsAction::Nothing => {}
            }
        }
        let previous = *self.updates.progress.borrow();
        self.updates.show(shown(&identity, status, sent, previous));
        Decision::Nothing
    }

    fn answer(&self, status: &UpdateStatus) -> Answer {
        match &self.updates.bundled {
            Some(bundled) => decision::answer(&bundled.identity(), status),
            None => Answer::GoesOn,
        }
    }

    fn show_sending(&self, percent: Percent) {
        if let Some(bundled) = &self.updates.bundled {
            self.updates.show(OsUpdateProgress::Sending {
                version: bundled.identity().version,
                percent,
            });
        }
    }

    fn show_sent(&self) {
        if let Some(bundled) = &self.updates.bundled {
            tracing::info!("TinyThing OS is sent");
            self.updates.show(OsUpdateProgress::Installing {
                version: bundled.identity().version,
            });
        }
    }

    fn withdraw(&self) {
        self.updates.withdrawn.store(true, Ordering::Relaxed);
        self.updates.show(OsUpdateProgress::Idle);
    }
}

impl Drop for OsRun {
    /// A connection that ends while sending abandons the package (no
    /// resume), and one that ends while waiting has nothing to wait for any
    /// more. One that ends after everything was sent most likely ends for
    /// the reboot: the Device reports how it went once it is back, so the
    /// progress stays.
    fn drop(&mut self) {
        let abandoned = matches!(
            *self.updates.progress.borrow(),
            OsUpdateProgress::Sending { .. } | OsUpdateProgress::Waiting { .. }
        );
        if abandoned {
            self.updates.show(OsUpdateProgress::Idle);
        }
    }
}

/// The progress the Device's `status` shows when nothing is being sent, for
/// the `bundled` OS; `sent` tells what this connection has sent of it and
/// `previous` is the progress shown before. A refusal counts as this Tray
/// app's when it names the bundled hash, or names no package and this
/// connection sent one, and a refusal as busy is none. A Confirm counts as done when this Tray app followed
/// the update to it (sent it, or saw it being installed or checked).
fn shown(
    bundled: &PackageIdentity,
    status: &UpdateStatus,
    sent: Sent,
    previous: OsUpdateProgress,
) -> OsUpdateProgress {
    let kept = status.os.map(|os| os.version);
    let failed = |reason| OsUpdateProgress::Failed {
        version: bundled.version,
        kept,
        reason,
    };
    let done = OsUpdateProgress::Done {
        version: bundled.version,
    };
    let followed = matches!(
        previous,
        OsUpdateProgress::Sending { .. }
            | OsUpdateProgress::Installing { .. }
            | OsUpdateProgress::Restarting { .. }
            | OsUpdateProgress::Checking { .. }
            | OsUpdateProgress::Done { .. }
    );
    match status.os_update {
        OsUpdateState::Receiving if sent == Sent::Yes => OsUpdateProgress::Installing {
            version: bundled.version,
        },
        OsUpdateState::Installed { os } => OsUpdateProgress::Restarting {
            version: os.version,
        },
        OsUpdateState::Trial { os } => OsUpdateProgress::Checking {
            version: os.version,
        },
        OsUpdateState::Confirmed { os } if os.sha256 == bundled.sha256 => {
            if followed || sent.any() {
                done
            } else {
                OsUpdateProgress::Idle
            }
        }
        OsUpdateState::FellBack { os, reason } if os.sha256 == bundled.sha256 => {
            failed(OsUpdateFailure::FellBack(reason))
        }
        // A busy Device is no failure: the package goes again.
        OsUpdateState::Refused { reason, os }
            if reason != RefusedReason::Busy
                && os.map_or(sent.any(), |os| os.sha256 == bundled.sha256) =>
        {
            failed(OsUpdateFailure::Refused(reason))
        }
        // Done stays done while the Device runs it (a later Begin of an App
        // update, say, replaces the Confirmed in the status).
        _ if previous == done && status.os.is_none_or(|os| os.sha256 == Some(bundled.sha256)) => {
            done
        }
        _ => OsUpdateProgress::Idle,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{OsIdentity, Sha256Hash};

    const OLD: SoftwareVersion = SoftwareVersion::new(0, 1, 0);
    const NEW: SoftwareVersion = SoftwareVersion::new(0, 2, 0);

    fn bundled() -> PackageIdentity {
        PackageIdentity {
            version: NEW,
            sha256: Sha256Hash([2; 32]),
        }
    }

    fn booted(
        version: SoftwareVersion,
        sha256: Sha256Hash,
        os_update: OsUpdateState,
    ) -> UpdateStatus {
        UpdateStatus {
            os: Some(OsIdentity {
                version,
                sha256: Some(sha256),
                image: protocol::ImageKind::Dev,
            }),
            os_update,
            ..UpdateStatus::default()
        }
    }

    #[test]
    fn a_confirm_of_an_update_followed_here_is_done_and_one_from_elsewhere_is_not_shown() {
        let status = booted(
            NEW,
            bundled().sha256,
            OsUpdateState::Confirmed { os: bundled() },
        );
        assert_eq!(
            shown(
                &bundled(),
                &status,
                Sent::No,
                OsUpdateProgress::Checking { version: NEW }
            ),
            OsUpdateProgress::Done { version: NEW }
        );
        assert_eq!(
            shown(&bundled(), &status, Sent::No, OsUpdateProgress::Idle),
            OsUpdateProgress::Idle
        );
    }

    #[test]
    fn done_stays_while_the_device_runs_it() {
        let status = booted(NEW, bundled().sha256, OsUpdateState::Idle);
        let done = OsUpdateProgress::Done { version: NEW };
        assert_eq!(shown(&bundled(), &status, Sent::No, done), done);
        let other = booted(OLD, Sha256Hash([1; 32]), OsUpdateState::Idle);
        assert_eq!(
            shown(&bundled(), &other, Sent::No, done),
            OsUpdateProgress::Idle
        );
    }

    #[test]
    fn a_refusal_of_another_package_is_not_shown() {
        let status = booted(
            OLD,
            Sha256Hash([1; 32]),
            OsUpdateState::Refused {
                reason: RefusedReason::Storage,
                os: Some(PackageIdentity {
                    version: NEW,
                    sha256: Sha256Hash([9; 32]),
                }),
            },
        );
        assert_eq!(
            shown(&bundled(), &status, Sent::Yes, OsUpdateProgress::Idle),
            OsUpdateProgress::Idle
        );
    }

    #[test]
    fn a_busy_device_is_no_failure() {
        let status = booted(
            OLD,
            Sha256Hash([1; 32]),
            OsUpdateState::Refused {
                reason: RefusedReason::Busy,
                os: Some(bundled()),
            },
        );
        assert_eq!(
            shown(&bundled(), &status, Sent::Yes, OsUpdateProgress::Idle),
            OsUpdateProgress::Idle
        );
    }

    #[test]
    fn a_refusal_naming_no_package_is_shown_only_after_sending() {
        let status = booted(
            OLD,
            Sha256Hash([1; 32]),
            OsUpdateState::Refused {
                reason: RefusedReason::UntrustedKey,
                os: None,
            },
        );
        assert_eq!(
            shown(&bundled(), &status, Sent::No, OsUpdateProgress::Idle),
            OsUpdateProgress::Idle
        );
        assert_eq!(
            shown(
                &bundled(),
                &status,
                Sent::EndedByRefusal,
                OsUpdateProgress::Idle
            ),
            OsUpdateProgress::Failed {
                version: NEW,
                kept: Some(OLD),
                reason: OsUpdateFailure::Refused(RefusedReason::UntrustedKey),
            }
        );
    }
}
