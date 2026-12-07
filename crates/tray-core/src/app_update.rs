//! App updates from the Tray app's side: whether the Device gets the Device
//! app bundled in the Tray app, and sending it.

mod bundled;
mod decision;
#[cfg(test)]
pub(crate) mod fixtures;

pub use bundled::{BundledApp, BundledAppError};
pub use decision::{Action, decide};

pub(crate) use decision::under_way;

use crate::delivery::{Answer, Sent};
use crate::os_update::Playback;
use crate::update_run::{Decision, KindRun};
use decision::answer;
use protocol::{
    AppUpdateState, PackageIdentity, Percent, RefusedReason, RollbackReason, SoftwareVersion,
    UpdateStatus,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::watch;

/// The App updates of one [`Connection`](crate::Connection), across its
/// sessions: the bundled package and the progress shown. Clones share both.
/// What to send is decided anew from the Device's status in every session
/// ([`decide`]), which names the packages that failed.
#[derive(Debug, Clone)]
pub(crate) struct AppUpdates {
    bundled: Option<BundledApp>,
    progress: watch::Sender<AppUpdateProgress>,
    /// The package could not be read while it was sent: it is offered no
    /// more while the Tray app runs.
    withdrawn: Arc<AtomicBool>,
}

impl Default for AppUpdates {
    fn default() -> Self {
        Self::new(None)
    }
}

impl AppUpdates {
    pub(crate) fn new(bundled: Option<BundledApp>) -> Self {
        Self {
            bundled,
            progress: watch::Sender::new(AppUpdateProgress::Idle),
            withdrawn: Arc::default(),
        }
    }

    pub(crate) fn bundled(&self) -> Option<&BundledApp> {
        self.bundled.as_ref()
    }

    /// The package offered: the bundled one, unless it was withdrawn.
    fn offered(&self) -> Option<&BundledApp> {
        self.bundled
            .as_ref()
            .filter(|_| !self.withdrawn.load(Ordering::Relaxed))
    }

    pub(crate) fn progress(&self) -> watch::Receiver<AppUpdateProgress> {
        self.progress.subscribe()
    }

    /// The App update of one session or update channel.
    pub(crate) fn run(&self) -> AppRun {
        AppRun {
            updates: self.clone(),
        }
    }

    fn show(&self, progress: AppUpdateProgress) {
        self.progress.send_if_modified(|shown| {
            if *shown == progress {
                return false;
            }
            tracing::debug!(?progress, "App update");
            *shown = progress;
            true
        });
    }
}

/// The App update over one session or update channel: whether the bundled
/// package goes out ([`decide`]), and the progress. The
/// [`UpdateRun`](crate::update_run::UpdateRun) sends it.
#[derive(Debug)]
pub(crate) struct AppRun {
    updates: AppUpdates,
}

impl KindRun for AppRun {
    /// Starts the bundled package if [`decide`] says so, it may start and
    /// nothing went out over this connection yet; else shows the progress
    /// the status calls for. Something playing does not hold it back.
    fn decide(
        &self,
        status: &UpdateStatus,
        _playback: Playback,
        sent: Sent,
        may_start: bool,
    ) -> Decision {
        let Some(bundled) = self.updates.offered() else {
            self.updates.show(AppUpdateProgress::Idle);
            return Decision::Nothing;
        };
        let identity = bundled.identity();
        let due = sent == Sent::No && decide(Some(&identity), status) == Action::Send;
        if due && may_start {
            tracing::info!(
                version = %identity.version,
                sha256 = %identity.sha256,
                installed = ?status.installed_app,
                "sending the bundled Device app to the Device"
            );
            self.show_sending(Percent::MIN);
            return Decision::Start(bundled.transfer());
        }
        let progress = shown(&identity, status, sent);
        // A later connection did not send it, but the Device still runs what
        // an earlier one sent (or cannot tell yet, right after the
        // Handshake): done stays done.
        let done = AppUpdateProgress::Done {
            version: identity.version,
        };
        let device_app_stays = status
            .installed_app
            .is_none_or(|installed| installed.sha256 == identity.sha256);
        let done_stays = progress == AppUpdateProgress::Idle
            && *self.updates.progress.borrow() == done
            && device_app_stays;
        if !done_stays {
            self.updates.show(progress);
        }
        if due {
            Decision::Due
        } else {
            Decision::Nothing
        }
    }

    fn answer(&self, status: &UpdateStatus) -> Answer {
        match &self.updates.bundled {
            Some(bundled) => answer(&bundled.identity(), status),
            None => Answer::GoesOn,
        }
    }

    fn show_sending(&self, percent: Percent) {
        if let Some(bundled) = &self.updates.bundled {
            self.updates.show(AppUpdateProgress::Sending {
                version: bundled.identity().version,
                percent,
            });
        }
    }

    fn show_sent(&self) {
        tracing::info!("the bundled Device app is sent");
    }

    fn withdraw(&self) {
        self.updates.withdrawn.store(true, Ordering::Relaxed);
        self.updates.show(AppUpdateProgress::Idle);
    }
}

impl Drop for AppRun {
    /// A connection that ends while sending abandons the package (no resume),
    /// and one that ends while the Device checks what arrived, or checks the
    /// new Device app, can no longer tell how that goes: nothing is going on
    /// that this Tray app can show. A finished or failed update stays shown.
    fn drop(&mut self) {
        let in_flight = matches!(
            *self.updates.progress.borrow(),
            AppUpdateProgress::Sending { .. } | AppUpdateProgress::Checking { .. }
        );
        if in_flight {
            self.updates.show(AppUpdateProgress::Idle);
        }
    }
}

/// How far the App update has got, as the tray icon and the Settings window
/// show it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum AppUpdateProgress {
    /// No App update to show: none needed, none possible (no package bundled,
    /// or a Device that cannot tell its Device app), or one under way from
    /// another Tray app.
    #[default]
    Idle,
    /// The Device app `version` is being sent to the Device.
    Sending {
        version: SoftwareVersion,
        percent: Percent,
    },
    /// The new Device app `version` is installed and runs on trial.
    Checking { version: SoftwareVersion },
    /// The App update to `version` failed, and the Device kept the Device app
    /// `kept` (`None` when the Device cannot tell).
    Failed {
        version: SoftwareVersion,
        kept: Option<SoftwareVersion>,
        reason: UpdateFailure,
    },
    /// The Device runs the bundled Device app `version`, sent by this Tray
    /// app.
    Done { version: SoftwareVersion },
}

/// Why an App update failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UpdateFailure {
    /// The Device daemon refused the package.
    Refused(RefusedReason),
    /// The new Device app failed its trial, and the previous one runs again.
    RolledBack(RollbackReason),
}

/// The progress the Device's `status` shows when nothing is being sent, for
/// the `bundled` Device app; `sent` tells what this connection has sent of it.
/// A refusal counts as this Tray app's when it names the bundled hash, or
/// names no package and this connection sent one, and a refusal as busy is
/// none.
fn shown(bundled: &PackageIdentity, status: &UpdateStatus, sent: Sent) -> AppUpdateProgress {
    let kept = status.installed_app.map(|installed| installed.version);
    let runs_bundled = status
        .installed_app
        .is_some_and(|installed| installed.sha256 == bundled.sha256);
    let failed = |reason| AppUpdateProgress::Failed {
        version: bundled.version,
        kept,
        reason,
    };
    match status.app_update {
        AppUpdateState::Trial { app } => AppUpdateProgress::Checking {
            version: app.version,
        },
        // Still checking what arrived (a run that the Device refused has
        // nothing arriving from it).
        AppUpdateState::Receiving if sent == Sent::Yes => AppUpdateProgress::Sending {
            version: bundled.version,
            percent: Percent::MAX,
        },
        _ if runs_bundled => {
            if sent.any() {
                AppUpdateProgress::Done {
                    version: bundled.version,
                }
            } else {
                AppUpdateProgress::Idle
            }
        }
        AppUpdateState::RolledBack { app, reason } if app.sha256 == bundled.sha256 => {
            failed(UpdateFailure::RolledBack(reason))
        }
        // A busy Device is no failure: the package goes again.
        AppUpdateState::Refused { reason, app }
            if reason != RefusedReason::Busy
                && app.map_or(sent.any(), |app| app.sha256 == bundled.sha256) =>
        {
            failed(UpdateFailure::Refused(reason))
        }
        _ => AppUpdateProgress::Idle,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_update::fixtures::{NEW, OLD, app, bundled, running};

    #[test]
    fn a_device_app_on_trial_is_being_checked() {
        let status = UpdateStatus {
            app_update: AppUpdateState::Trial { app: app(NEW, 2) },
            ..running(NEW, 2)
        };
        assert_eq!(
            shown(&bundled(NEW, 2), &status, Sent::Yes),
            AppUpdateProgress::Checking { version: NEW }
        );
    }

    #[test]
    fn the_bundled_device_app_running_after_sending_it_is_done() {
        assert_eq!(
            shown(&bundled(NEW, 2), &running(NEW, 2), Sent::Yes),
            AppUpdateProgress::Done { version: NEW }
        );
    }

    #[test]
    fn the_bundled_device_app_running_without_sending_it_is_idle() {
        assert_eq!(
            shown(&bundled(NEW, 2), &running(NEW, 2), Sent::No),
            AppUpdateProgress::Idle
        );
    }

    #[test]
    fn a_rolled_back_bundled_device_app_failed_and_the_previous_one_is_kept() {
        let status = UpdateStatus {
            app_update: AppUpdateState::RolledBack {
                app: app(NEW, 2),
                reason: RollbackReason::Crashed,
            },
            ..running(OLD, 1)
        };
        assert_eq!(
            shown(&bundled(NEW, 2), &status, Sent::No),
            AppUpdateProgress::Failed {
                version: NEW,
                kept: Some(OLD),
                reason: UpdateFailure::RolledBack(RollbackReason::Crashed),
            }
        );
    }

    #[test]
    fn a_refusal_after_sending_failed() {
        let status = UpdateStatus {
            app_update: AppUpdateState::Refused {
                reason: RefusedReason::Damaged,
                app: Some(app(NEW, 2)),
            },
            ..running(OLD, 1)
        };
        assert_eq!(
            shown(&bundled(NEW, 2), &status, Sent::Yes),
            AppUpdateProgress::Failed {
                version: NEW,
                kept: Some(OLD),
                reason: UpdateFailure::Refused(RefusedReason::Damaged),
            }
        );
    }

    #[test]
    fn a_refusal_of_a_package_from_elsewhere_is_not_shown() {
        let status = UpdateStatus {
            app_update: AppUpdateState::Refused {
                reason: RefusedReason::Damaged,
                app: Some(app(OLD, 3)),
            },
            ..running(OLD, 1)
        };
        assert_eq!(
            shown(&bundled(NEW, 2), &status, Sent::No),
            AppUpdateProgress::Idle
        );
    }

    #[test]
    fn a_refusal_as_failed_before_is_shown_without_sending() {
        let status = UpdateStatus {
            app_update: AppUpdateState::Refused {
                reason: RefusedReason::FailedBefore,
                app: Some(app(NEW, 2)),
            },
            ..running(OLD, 1)
        };
        assert_eq!(
            shown(&bundled(NEW, 2), &status, Sent::No),
            AppUpdateProgress::Failed {
                version: NEW,
                kept: Some(OLD),
                reason: UpdateFailure::Refused(RefusedReason::FailedBefore),
            }
        );
    }

    #[test]
    fn a_busy_device_is_no_failure() {
        let status = UpdateStatus {
            app_update: AppUpdateState::Refused {
                reason: RefusedReason::Busy,
                app: Some(app(NEW, 2)),
            },
            ..running(OLD, 1)
        };
        assert_eq!(
            shown(&bundled(NEW, 2), &status, Sent::Yes),
            AppUpdateProgress::Idle
        );
    }

    #[test]
    fn a_device_still_receiving_after_everything_was_sent_shows_it_all_sent() {
        let status = UpdateStatus {
            app_update: AppUpdateState::Receiving,
            ..running(OLD, 1)
        };
        assert_eq!(
            shown(&bundled(NEW, 2), &status, Sent::Yes),
            AppUpdateProgress::Sending {
                version: NEW,
                percent: Percent::MAX
            }
        );
    }
}
