//! App updates from the Tray app's side: whether the Device gets the Device
//! app bundled in the Tray app, and sending it.

use app_package::{Package, PackageError};
use protocol::{
    AppUpdateState, MAX_UPDATE_CHUNK, OsUpdateState, PackageHead, PackageIdentity, Percent,
    RefusedReason, RollbackReason, SoftwareVersion, TooLong, UpdateChunk, UpdatePart, UpdateStatus,
};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::watch;

/// The Device app package bundled in the Tray app, ready to send. Clones
/// share the package.
#[derive(Debug, Clone)]
pub struct BundledApp {
    package: Arc<Package>,
    head: PackageHead,
}

/// A Device app package the Tray app cannot send.
#[derive(Debug, thiserror::Error)]
pub enum BundledAppError {
    #[error("cannot read the Device app package: {0}")]
    Read(#[from] PackageError),
    #[error("the Device app package's head is too long to send: {0}")]
    HeadTooLong(#[from] TooLong),
}

impl BundledApp {
    /// `package`, ready to send.
    pub fn new(package: Package) -> Result<Self, BundledAppError> {
        let head = PackageHead::new(package.signed_manifest().to_bytes())?;
        Ok(Self {
            package: Arc::new(package),
            head,
        })
    }

    /// The package in the file at `path`.
    pub fn read(path: &Path) -> Result<Self, BundledAppError> {
        let file = std::fs::File::open(path).map_err(PackageError::from)?;
        Self::new(Package::read_from(std::io::BufReader::new(file))?)
    }

    /// Which Device app it carries, as its manifest states.
    pub fn identity(&self) -> PackageIdentity {
        let manifest = self.package.manifest();
        PackageIdentity {
            version: manifest.version,
            sha256: manifest.payload_sha256,
        }
    }
}

/// Sending one package: its Begin, its payload in chunks of at most
/// [`MAX_UPDATE_CHUNK`] bytes, then its End.
#[derive(Debug)]
struct Transfer {
    bundled: BundledApp,
    /// The next part: `None` for the Begin, else how much of the payload has
    /// gone out.
    sent: Option<usize>,
    ended: bool,
}

impl Transfer {
    fn new(bundled: BundledApp) -> Self {
        Self {
            bundled,
            sent: None,
            ended: false,
        }
    }

    /// The next part to send, `None` after the End.
    fn next_part(&mut self) -> Option<UpdatePart> {
        let payload = self.bundled.package.payload();
        let Some(sent) = self.sent else {
            self.sent = Some(0);
            return Some(UpdatePart::BeginApp(self.bundled.head.clone()));
        };
        if sent < payload.len() {
            let end = payload.len().min(sent + MAX_UPDATE_CHUNK);
            self.sent = Some(end);
            let chunk = UpdateChunk::new(payload[sent..end].to_vec())
                .expect("a slice of at most MAX_UPDATE_CHUNK bytes fits a chunk");
            return Some(UpdatePart::Chunk(chunk));
        }
        if self.ended {
            return None;
        }
        self.ended = true;
        Some(UpdatePart::End)
    }

    /// How much of the payload has gone out.
    fn percent(&self) -> Percent {
        let total = self.bundled.package.payload().len();
        let sent = self.sent.unwrap_or(0);
        // An empty payload is all sent at once.
        let percent = sent.saturating_mul(100).checked_div(total).unwrap_or(100);
        Percent::new(u8::try_from(percent).unwrap_or(100)).unwrap_or(Percent::MAX)
    }
}

/// The App updates of one [`Connection`](crate::Connection), across its
/// sessions: the bundled package and the progress shown. Clones share both.
/// What to send is decided anew from the Device's status in every session
/// ([`decide`]), which names the packages that failed.
#[derive(Debug, Clone)]
pub(crate) struct AppUpdates {
    bundled: Option<BundledApp>,
    progress: watch::Sender<AppUpdateProgress>,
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
        }
    }

    pub(crate) fn bundled(&self) -> Option<&BundledApp> {
        self.bundled.as_ref()
    }

    pub(crate) fn progress(&self) -> watch::Receiver<AppUpdateProgress> {
        self.progress.subscribe()
    }

    /// The App update of one session or update channel.
    pub(crate) fn run(&self) -> UpdateRun {
        UpdateRun {
            updates: self.clone(),
            state: RunState::NotYet,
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

/// The App update over one session or update channel: sends the bundled
/// package at most once, when [`decide`] says so, stops when the Device
/// refuses it ([`ends_sending`]), and shows the progress.
/// The sending loop takes the parts with [`next_part`](Self::next_part)
/// last, so its heartbeats go out between the chunks.
#[derive(Debug)]
pub(crate) struct UpdateRun {
    updates: AppUpdates,
    state: RunState,
}

#[derive(Debug)]
enum RunState {
    /// Nothing sent yet.
    NotYet,
    Sending(Transfer),
    /// Sent, or the Device refused it: nothing more over this connection.
    Over,
}

impl UpdateRun {
    /// The Device daemon reports `status`: starts sending if [`decide`] says
    /// so and nothing went out over this connection yet, gives up sending
    /// when the Device refuses the package, and shows the progress. The Device
    /// daemon reports every refusal anew, so one identical to the status
    /// before the Begin counts.
    pub(crate) fn status(&mut self, status: &UpdateStatus) {
        let Some(bundled) = self.updates.bundled.clone() else {
            return;
        };
        let identity = bundled.identity();
        match &self.state {
            RunState::NotYet => {
                if decide(Some(&identity), status) == Action::Send {
                    tracing::info!(
                        version = %identity.version,
                        sha256 = %identity.sha256,
                        installed = ?status.installed_app,
                        "sending the bundled Device app to the Device"
                    );
                    self.state = RunState::Sending(Transfer::new(bundled));
                    self.show_sending();
                    return;
                }
            }
            RunState::Sending(_) => {
                if !ends_sending(&identity, &status.app_update) {
                    return;
                }
                tracing::warn!(update = ?status.app_update, "the Device refused the App update; sending no more");
                self.state = RunState::Over;
            }
            RunState::Over => {}
        }
        let sent = !matches!(self.state, RunState::NotYet);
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
        if progress == AppUpdateProgress::Idle
            && *self.updates.progress.borrow() == done
            && device_app_stays
        {
            return;
        }
        self.updates.show(progress);
    }

    /// Whether a part waits to go out ([`next_part`](Self::next_part)).
    pub(crate) fn sending(&self) -> bool {
        matches!(self.state, RunState::Sending(..))
    }

    /// The next part to send, while [`sending`](Self::sending); `None`
    /// otherwise.
    pub(crate) fn next_part(&mut self) -> Option<UpdatePart> {
        let RunState::Sending(transfer) = &mut self.state else {
            return None;
        };
        let part = transfer.next_part();
        if part.is_none() || part == Some(UpdatePart::End) {
            tracing::info!("the bundled Device app is sent");
            self.state = RunState::Over;
        } else {
            self.show_sending();
        }
        part
    }

    fn show_sending(&self) {
        if let RunState::Sending(transfer) = &self.state {
            self.updates.show(AppUpdateProgress::Sending {
                version: transfer.bundled.identity().version,
                percent: transfer.percent(),
            });
        }
    }
}

impl Drop for UpdateRun {
    /// A connection that ends while sending abandons the package (no resume):
    /// nothing is being sent any more.
    fn drop(&mut self) {
        if self.sending() {
            self.updates.show(AppUpdateProgress::Idle);
        }
    }
}

/// What to do about the Device app, from what the Device daemon reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Send the bundled package.
    Send,
    /// Send nothing (now).
    Nothing,
}

/// Whether the Device gets the `bundled` Device app, from the Device's
/// `status`: when the Device app it runs has another hash (a downgrade too,
/// ADR-0009), no Device update is under way, and the bundled one has not
/// failed there before: no rollback or refusal as `FailedBefore` names its
/// hash.
pub fn decide(bundled: Option<&PackageIdentity>, status: &UpdateStatus) -> Action {
    let (Some(bundled), Some(installed)) = (bundled, status.installed_app) else {
        return Action::Nothing;
    };
    if installed.sha256 == bundled.sha256 || under_way(status) {
        return Action::Nothing;
    }
    match status.app_update {
        AppUpdateState::RolledBack { app, .. } if app.sha256 == bundled.sha256 => Action::Nothing,
        AppUpdateState::Refused {
            reason: RefusedReason::FailedBefore,
            app: Some(app),
        } if app.sha256 == bundled.sha256 => Action::Nothing,
        _ => Action::Send,
    }
}

/// Whether the Device's App update `state` ends the sending of `bundled`: a
/// refusal that names no package (it could be this one) or this one, or this
/// one rolled back. A refusal or rollback of another package does not.
fn ends_sending(bundled: &PackageIdentity, state: &AppUpdateState) -> bool {
    match state {
        AppUpdateState::Refused { app: None, .. } => true,
        AppUpdateState::Refused { app: Some(app), .. } | AppUpdateState::RolledBack { app, .. } => {
            app.sha256 == bundled.sha256
        }
        _ => false,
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
/// the `bundled` Device app; `sent` tells whether this connection has sent it.
/// A refusal counts as this Tray app's when it names the bundled hash, or
/// names no package and this connection sent one.
fn shown(bundled: &PackageIdentity, status: &UpdateStatus, sent: bool) -> AppUpdateProgress {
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
        // Still checking what arrived.
        AppUpdateState::Receiving if sent => AppUpdateProgress::Sending {
            version: bundled.version,
            percent: Percent::MAX,
        },
        _ if runs_bundled => {
            if sent {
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
        AppUpdateState::Refused { reason, app }
            if app.map_or(sent, |app| app.sha256 == bundled.sha256) =>
        {
            failed(UpdateFailure::Refused(reason))
        }
        _ => AppUpdateProgress::Idle,
    }
}

/// Whether a Device update is under way: one the Device daemon would refuse a
/// new one for, or one that is still arriving (from another Tray app).
fn under_way(status: &UpdateStatus) -> bool {
    matches!(
        status.app_update,
        AppUpdateState::Receiving | AppUpdateState::Trial { .. }
    ) || matches!(
        status.os_update,
        OsUpdateState::Receiving | OsUpdateState::Installed { .. } | OsUpdateState::Trial { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::Sha256Hash;

    const OLD: SoftwareVersion = SoftwareVersion::new(0, 1, 0);
    const NEW: SoftwareVersion = SoftwareVersion::new(0, 2, 0);

    /// The Device app `version` whose hash is all `hash` bytes.
    fn app(version: SoftwareVersion, hash: u8) -> PackageIdentity {
        PackageIdentity {
            version,
            sha256: Sha256Hash([hash; 32]),
        }
    }

    fn bundled(version: SoftwareVersion, hash: u8) -> PackageIdentity {
        app(version, hash)
    }

    fn running(version: SoftwareVersion, hash: u8) -> UpdateStatus {
        UpdateStatus {
            installed_app: Some(app(version, hash)),
            ..UpdateStatus::default()
        }
    }

    #[test]
    fn a_device_app_with_another_hash_gets_the_bundled_one() {
        assert_eq!(
            decide(Some(&bundled(NEW, 2)), &running(OLD, 1)),
            Action::Send
        );
    }

    #[test]
    fn the_same_version_with_another_hash_differs() {
        assert_eq!(
            decide(Some(&bundled(OLD, 2)), &running(OLD, 1)),
            Action::Send
        );
    }

    #[test]
    fn an_older_bundled_device_app_is_sent_too() {
        assert_eq!(
            decide(Some(&bundled(OLD, 1)), &running(NEW, 2)),
            Action::Send
        );
    }

    #[test]
    fn the_same_hash_needs_nothing() {
        assert_eq!(
            decide(Some(&bundled(NEW, 2)), &running(OLD, 2)),
            Action::Nothing
        );
    }

    #[test]
    fn no_bundled_package_sends_nothing() {
        assert_eq!(decide(None, &running(OLD, 1)), Action::Nothing);
    }

    #[test]
    fn a_device_that_cannot_tell_its_device_app_gets_nothing() {
        assert_eq!(
            decide(Some(&bundled(NEW, 2)), &UpdateStatus::default()),
            Action::Nothing
        );
    }

    #[test]
    fn nothing_while_a_device_update_is_under_way() {
        let busy = [
            (AppUpdateState::Receiving, OsUpdateState::Idle),
            (
                AppUpdateState::Trial { app: app(NEW, 2) },
                OsUpdateState::Idle,
            ),
            (AppUpdateState::Idle, OsUpdateState::Receiving),
            (
                AppUpdateState::Idle,
                OsUpdateState::Installed { os: app(NEW, 9) },
            ),
            (
                AppUpdateState::Idle,
                OsUpdateState::Trial { os: app(NEW, 9) },
            ),
        ];
        for (app_update, os_update) in busy {
            let status = UpdateStatus {
                app_update,
                os_update,
                ..running(OLD, 1)
            };
            assert_eq!(
                decide(Some(&bundled(NEW, 2)), &status),
                Action::Nothing,
                "{app_update:?}, {os_update:?}"
            );
        }
    }

    #[test]
    fn a_bundled_device_app_that_was_rolled_back_is_not_sent_again() {
        let status = UpdateStatus {
            app_update: AppUpdateState::RolledBack {
                app: app(NEW, 2),
                reason: RollbackReason::Crashed,
            },
            ..running(OLD, 1)
        };
        assert_eq!(decide(Some(&bundled(NEW, 2)), &status), Action::Nothing);
    }

    #[test]
    fn another_device_app_that_was_rolled_back_does_not_stop_the_bundled_one() {
        let status = UpdateStatus {
            app_update: AppUpdateState::RolledBack {
                app: app(OLD, 3),
                reason: RollbackReason::Crashed,
            },
            ..running(OLD, 1)
        };
        assert_eq!(decide(Some(&bundled(NEW, 2)), &status), Action::Send);
    }

    #[test]
    fn a_package_refused_as_failed_before_is_not_sent_again() {
        let status = UpdateStatus {
            app_update: AppUpdateState::Refused {
                reason: RefusedReason::FailedBefore,
                app: Some(app(NEW, 2)),
            },
            ..running(OLD, 1)
        };
        assert_eq!(decide(Some(&bundled(NEW, 2)), &status), Action::Nothing);
    }

    #[test]
    fn a_rolled_back_build_does_not_block_another_build_of_the_same_version() {
        // Every dev build is 0.1.0: the hash tells them apart.
        let status = UpdateStatus {
            app_update: AppUpdateState::RolledBack {
                app: app(OLD, 1),
                reason: RollbackReason::Crashed,
            },
            ..running(OLD, 3)
        };
        assert_eq!(decide(Some(&bundled(OLD, 2)), &status), Action::Send);
        assert_eq!(
            decide(Some(&bundled(OLD, 1)), &status),
            Action::Nothing,
            "the build that was rolled back is still blocked"
        );
    }

    #[test]
    fn a_refusal_of_another_build_as_failed_before_does_not_block_the_bundled_one() {
        let status = UpdateStatus {
            app_update: AppUpdateState::Refused {
                reason: RefusedReason::FailedBefore,
                app: Some(app(OLD, 1)),
            },
            ..running(OLD, 3)
        };
        assert_eq!(decide(Some(&bundled(OLD, 2)), &status), Action::Send);
    }

    #[test]
    fn a_package_refused_for_another_reason_is_sent_again() {
        let status = UpdateStatus {
            app_update: AppUpdateState::Refused {
                reason: RefusedReason::Storage,
                app: Some(app(NEW, 2)),
            },
            ..running(OLD, 1)
        };
        assert_eq!(decide(Some(&bundled(NEW, 2)), &status), Action::Send);
    }

    #[test]
    fn a_device_app_on_trial_is_being_checked() {
        let status = UpdateStatus {
            app_update: AppUpdateState::Trial { app: app(NEW, 2) },
            ..running(NEW, 2)
        };
        assert_eq!(
            shown(&bundled(NEW, 2), &status, true),
            AppUpdateProgress::Checking { version: NEW }
        );
    }

    #[test]
    fn the_bundled_device_app_running_after_sending_it_is_done() {
        assert_eq!(
            shown(&bundled(NEW, 2), &running(NEW, 2), true),
            AppUpdateProgress::Done { version: NEW }
        );
    }

    #[test]
    fn the_bundled_device_app_running_without_sending_it_is_idle() {
        assert_eq!(
            shown(&bundled(NEW, 2), &running(NEW, 2), false),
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
            shown(&bundled(NEW, 2), &status, false),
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
            shown(&bundled(NEW, 2), &status, true),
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
            shown(&bundled(NEW, 2), &status, false),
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
            shown(&bundled(NEW, 2), &status, false),
            AppUpdateProgress::Failed {
                version: NEW,
                kept: Some(OLD),
                reason: UpdateFailure::Refused(RefusedReason::FailedBefore),
            }
        );
    }

    fn package_of(payload_len: usize) -> BundledApp {
        let payload = (0..payload_len).map(|i| (i % 251) as u8).collect();
        let info = app_package::AppInfo {
            version: NEW,
            target: "aarch64-unknown-linux-musl".to_owned(),
            local_protocol: protocol::local::LOCAL_PROTOCOL_VERSION,
        };
        let key = app_package::SigningKey::from_bytes(&[7; 32]);
        BundledApp::new(Package::build(payload, info, &key)).unwrap()
    }

    #[test]
    fn a_package_goes_out_as_begin_chunks_and_end() {
        let bundled = package_of(150 * 1024);
        let mut transfer = Transfer::new(bundled.clone());

        let parts: Vec<UpdatePart> = std::iter::from_fn(|| transfer.next_part()).collect();

        assert_eq!(
            parts.first(),
            Some(&UpdatePart::BeginApp(
                PackageHead::new(bundled.package.signed_manifest().to_bytes()).unwrap()
            ))
        );
        assert_eq!(parts.last(), Some(&UpdatePart::End));
        let chunks: Vec<&[u8]> = parts[1..parts.len() - 1]
            .iter()
            .map(|part| match part {
                UpdatePart::Chunk(chunk) => chunk.as_bytes(),
                other => panic!("expected a chunk, got {other:?}"),
            })
            .collect();
        assert_eq!(
            chunks.iter().map(|chunk| chunk.len()).collect::<Vec<_>>(),
            [64 * 1024, 64 * 1024, 22 * 1024]
        );
        assert_eq!(chunks.concat(), bundled.package.payload());
    }

    #[test]
    fn the_percentage_follows_the_payload_sent() {
        let mut transfer = Transfer::new(package_of(200));
        assert_eq!(transfer.percent(), Percent::MIN);
        transfer.next_part();
        assert_eq!(transfer.percent(), Percent::MIN, "after the Begin");
        while transfer.next_part().is_some() {}
        assert_eq!(transfer.percent(), Percent::MAX);
    }

    /// A run that is sending the package of `updates`.
    fn sending_run(updates: &AppUpdates) -> UpdateRun {
        let mut run = updates.run();
        run.status(&running(OLD, 1));
        assert!(run.sending());
        run
    }

    fn refused(reason: RefusedReason, app: Option<PackageIdentity>) -> UpdateStatus {
        UpdateStatus {
            app_update: AppUpdateState::Refused { reason, app },
            ..running(OLD, 1)
        }
    }

    #[test]
    fn a_refusal_that_names_no_package_stops_the_sending() {
        let updates = AppUpdates::new(Some(package_of(1024)));
        let mut run = sending_run(&updates);
        run.status(&refused(RefusedReason::Damaged, None));
        assert!(!run.sending());
    }

    #[test]
    fn a_refusal_that_names_the_bundled_package_stops_the_sending() {
        let bundled = package_of(1024);
        let updates = AppUpdates::new(Some(bundled.clone()));
        let mut run = sending_run(&updates);
        run.status(&refused(RefusedReason::Storage, Some(bundled.identity())));
        assert!(!run.sending());
    }

    #[test]
    fn a_rollback_of_the_bundled_package_stops_the_sending() {
        let bundled = package_of(1024);
        let updates = AppUpdates::new(Some(bundled.clone()));
        let mut run = sending_run(&updates);
        run.status(&UpdateStatus {
            app_update: AppUpdateState::RolledBack {
                app: bundled.identity(),
                reason: RollbackReason::Crashed,
            },
            ..running(OLD, 1)
        });
        assert!(!run.sending());
    }

    #[test]
    fn a_refusal_of_another_package_does_not_stop_the_sending() {
        let updates = AppUpdates::new(Some(package_of(1024)));
        let mut run = sending_run(&updates);
        run.status(&refused(RefusedReason::Busy, Some(app(NEW, 99))));
        assert!(run.sending());
    }

    #[test]
    fn a_device_still_receiving_after_everything_was_sent_shows_it_all_sent() {
        let status = UpdateStatus {
            app_update: AppUpdateState::Receiving,
            ..running(OLD, 1)
        };
        assert_eq!(
            shown(&bundled(NEW, 2), &status, true),
            AppUpdateProgress::Sending {
                version: NEW,
                percent: Percent::MAX
            }
        );
    }
}
