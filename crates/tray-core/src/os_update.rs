//! OS updates from the Tray app's side: whether the Device gets the
//! TinyThing OS package the Tray app offers, sending it once nothing plays,
//! and following it through the Device's reboot to its outcome.

mod bundled;
mod decision;

pub use bundled::{BundledOs, BundledOsError};
pub use decision::{OsAction, OsOrigin, Playback, decide_os};

use crate::delivery::{Delivery, Sent};
use decision::ends_sending;
use protocol::{
    FallbackReason, OsUpdateState, PackageIdentity, Percent, RefusedReason, SoftwareVersion,
    UpdatePart, UpdateStatus,
};
use tokio::sync::watch;

/// How far the OS update has got, as the tray icon and the Settings window
/// show it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum OsUpdateProgress {
    /// No OS update to show: none needed, none possible, or one under way
    /// from another Tray app that is not at a stage shown here.
    #[default]
    Idle,
    /// TinyThing OS `version` is due, and goes out once nothing plays.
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
        }
    }

    pub(crate) fn bundled(&self) -> Option<&BundledOs> {
        self.bundled.as_ref()
    }

    pub(crate) fn progress(&self) -> watch::Receiver<OsUpdateProgress> {
        self.progress.subscribe()
    }

    /// The OS update of one session or update channel.
    pub(crate) fn run(&self) -> OsRun {
        OsRun {
            updates: self.clone(),
            delivery: Delivery::NotYet,
            held: false,
            waiting: false,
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

/// The OS update over one session or update channel: sends the offered
/// package at most once, when [`decide_os`] says so and nothing holds it
/// back, stops when the Device refuses it or is busy with another Device
/// update, and shows the progress, also across the Device's reboot.
#[derive(Debug)]
pub(crate) struct OsRun {
    updates: OsUpdates,
    delivery: Delivery,
    /// Starts no sending while set: an App update is being sent.
    held: bool,
    /// The last status found the offered package due, but something plays.
    waiting: bool,
}

impl OsRun {
    /// Starts no sending while `held` (an App update is being sent).
    pub(crate) fn hold(&mut self, held: bool) {
        self.held = held;
    }

    /// Whether the last status found the offered package due, but
    /// something plays ([`OsAction::Wait`]).
    pub(crate) fn waiting(&self) -> bool {
        self.waiting
    }

    /// The Device daemon reports `status` while `playback` holds on the
    /// computer: starts sending if [`decide_os`] says so, nothing holds it
    /// back and nothing went out over this connection yet, gives up sending
    /// when the Device refuses the package or is busy otherwise (only a
    /// status that answers the Begin can), and shows the progress.
    pub(crate) fn status(&mut self, status: &UpdateStatus, playback: Playback) {
        let Some(bundled) = self.updates.bundled.clone() else {
            return;
        };
        let identity = bundled.identity();
        self.waiting = false;
        if self.delivery.not_yet() {
            match decide_os(Some(&identity), status, playback, bundled.origin()) {
                OsAction::Send if !self.held => {
                    tracing::info!(
                        version = %identity.version,
                        sha256 = %identity.sha256,
                        running = ?status.os,
                        path = %bundled.path().display(),
                        "sending TinyThing OS to the Device"
                    );
                    self.delivery.start(bundled.transfer(), status.begins);
                    self.show_sending();
                    return;
                }
                OsAction::Wait => {
                    self.waiting = true;
                    self.updates.show(OsUpdateProgress::Waiting {
                        version: identity.version,
                    });
                    return;
                }
                OsAction::Send | OsAction::Nothing => {}
            }
        } else if self.delivery.sending() {
            if !self.delivery.answered_by(status) || !ends_sending(&identity, status) {
                return;
            }
            tracing::warn!(os_update = ?status.os_update, app_update = ?status.app_update, "the Device refused the OS update or is busy; sending no more");
            self.delivery.refused();
        }
        let previous = *self.updates.progress.borrow();
        self.updates
            .show(shown(&identity, status, self.delivery.sent(), previous));
    }

    /// Whether a part waits to go out ([`next_part`](Self::next_part)).
    pub(crate) fn sending(&self) -> bool {
        self.delivery.sending()
    }

    /// The next part to send, while [`sending`](Self::sending); `None`
    /// otherwise.
    pub(crate) fn next_part(&mut self) -> Option<UpdatePart> {
        let part = self.delivery.next_part();
        if self.delivery.sending() {
            self.show_sending();
        } else if part.is_some()
            && let Some(bundled) = &self.updates.bundled
        {
            tracing::info!("TinyThing OS is sent");
            self.updates.show(OsUpdateProgress::Installing {
                version: bundled.identity().version,
            });
        }
        part
    }

    fn show_sending(&self) {
        if let (Some(bundled), Some(percent)) = (&self.updates.bundled, self.delivery.percent()) {
            self.updates.show(OsUpdateProgress::Sending {
                version: bundled.identity().version,
                percent,
            });
        }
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
/// connection sent one. A Confirm counts as done when this Tray app followed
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
        OsUpdateState::Refused { reason, os }
            if os.map_or(sent.any(), |os| os.sha256 == bundled.sha256) =>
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
