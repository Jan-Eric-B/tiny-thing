//! App updates from the Tray app's side: whether the Device gets the Device
//! app bundled in the Tray app, and sending it.

use app_package::{MAX_PAYLOAD_LEN, Package, PackageError, VerifyError};
use protocol::{
    AppUpdateState, MAX_UPDATE_CHUNK, OsUpdateState, PackageHead, PackageIdentity, Percent,
    RefusedReason, RollbackReason, SoftwareVersion, TooLong, UpdateChunk, UpdatePart, UpdateStatus,
};
use std::io::Read;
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

/// How far past the largest payload a package file is read: room for its head
/// (at most about 4.2 KiB).
const READ_MARGIN: u64 = 64 * 1024;

/// A Device app package the Tray app cannot send.
#[derive(Debug, thiserror::Error)]
pub enum BundledAppError {
    #[error("cannot read the Device app package: {0}")]
    Read(#[from] PackageError),
    #[error("the Device app package's head is too long to send: {0}")]
    HeadTooLong(#[from] TooLong),
    /// The payload is not what the manifest states (a cut-short or altered
    /// file), or too large for a Device: it would be refused, so it is not
    /// bundled.
    #[error("the Device app package is damaged: {0}")]
    Damaged(#[from] VerifyError),
}

impl BundledApp {
    /// `package`, ready to send.
    pub fn new(package: Package) -> Result<Self, BundledAppError> {
        package.check_payload()?;
        let head = PackageHead::new(package.signed_manifest().to_bytes())?;
        Ok(Self {
            package: Arc::new(package),
            head,
        })
    }

    /// The package in the file at `path`.
    pub fn read(path: &Path) -> Result<Self, BundledAppError> {
        let file = std::fs::File::open(path).map_err(PackageError::from)?;
        // A file larger than a package can be is not read to its end: the
        // payload that fills the margin is too large for `new` to accept.
        let limited = std::io::BufReader::new(file).take(MAX_PAYLOAD_LEN + READ_MARGIN);
        Self::new(Package::read_from(limited)?)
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
/// refuses it or is busy with another Device update ([`ends_sending`]), and
/// shows the progress.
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
    Sending {
        transfer: Transfer,
        /// The `begins` of the status this run decided to send on: a status
        /// that shows no more Begins handled is from before this run's Begin
        /// ([`answers_the_begin`]).
        begins_before: u32,
    },
    /// Everything was sent (`refused` false), or the Device refused the
    /// package or is busy otherwise (`refused`): nothing more over this
    /// connection.
    Over { refused: bool },
}

/// What a connection has sent of the bundled package, for [`shown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sent {
    /// Nothing.
    No,
    /// All of it, or the Begin and some of it.
    Yes,
    /// Some of it, until the Device refused it or turned out busy.
    EndedByRefusal,
}

impl Sent {
    fn any(self) -> bool {
        self != Self::No
    }
}

/// Whether a status with `begins` Begins handled is the Device daemon's
/// answer to (or later than) the Begin of a run that decided on a status with
/// `before`: only then does a refusal in it refer to that Begin and not to an
/// earlier one that the Device daemon repeats. The counter wraps.
fn answers_the_begin(begins: u32, before: u32) -> bool {
    let after = begins.wrapping_sub(before);
    (1..=u32::MAX / 2).contains(&after)
}

impl UpdateRun {
    /// The Device daemon reports `status`: starts sending if [`decide`] says
    /// so and nothing went out over this connection yet, gives up sending
    /// when the Device refuses the package or is busy otherwise, and shows
    /// the progress. A status that predates this run's Begin (it counts as
    /// many Begins handled as the one the run started on) never ends it, and
    /// while it sends, the progress is the transfer's.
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
                    self.state = RunState::Sending {
                        transfer: Transfer::new(bundled),
                        begins_before: status.begins,
                    };
                    self.show_sending();
                    return;
                }
            }
            RunState::Sending { begins_before, .. } => {
                if !answers_the_begin(status.begins, *begins_before)
                    || !ends_sending(&identity, status)
                {
                    return;
                }
                tracing::warn!(update = ?status.app_update, os_update = ?status.os_update, "the Device refused the App update or is busy; sending no more");
                self.state = RunState::Over { refused: true };
            }
            RunState::Over { .. } => {}
        }
        let sent = match self.state {
            RunState::NotYet => Sent::No,
            RunState::Over { refused: true } => Sent::EndedByRefusal,
            RunState::Sending { .. } | RunState::Over { refused: false } => Sent::Yes,
        };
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
        matches!(self.state, RunState::Sending { .. })
    }

    /// The next part to send, while [`sending`](Self::sending); `None`
    /// otherwise.
    pub(crate) fn next_part(&mut self) -> Option<UpdatePart> {
        let RunState::Sending { transfer, .. } = &mut self.state else {
            return None;
        };
        let part = transfer.next_part();
        if part.is_none() || part == Some(UpdatePart::End) {
            tracing::info!("the bundled Device app is sent");
            self.state = RunState::Over { refused: false };
        } else {
            self.show_sending();
        }
        part
    }

    fn show_sending(&self) {
        if let RunState::Sending { transfer, .. } = &self.state {
            self.updates.show(AppUpdateProgress::Sending {
                version: transfer.bundled.identity().version,
                percent: transfer.percent(),
            });
        }
    }
}

impl Drop for UpdateRun {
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

/// Whether the Device's `status` ends the sending of `bundled`: a refusal
/// that names no package (it could be this one) or this one, this one rolled
/// back, or a Device update the Device daemon would refuse more for: another
/// Device app on trial, or an OS update installed or on trial. A refusal or
/// rollback of another package does not.
fn ends_sending(bundled: &PackageIdentity, status: &UpdateStatus) -> bool {
    let busy_otherwise = matches!(
        status.app_update,
        AppUpdateState::Trial { app } if app.sha256 != bundled.sha256
    ) || matches!(
        status.os_update,
        OsUpdateState::Installed { .. } | OsUpdateState::Trial { .. }
    );
    busy_otherwise
        || match status.app_update {
            AppUpdateState::Refused { app: None, .. } => true,
            AppUpdateState::Refused { app: Some(app), .. }
            | AppUpdateState::RolledBack { app, .. } => app.sha256 == bundled.sha256,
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
/// the `bundled` Device app; `sent` tells what this connection has sent of it.
/// A refusal counts as this Tray app's when it names the bundled hash, or
/// names no package and this connection sent one.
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
        AppUpdateState::Refused { reason, app }
            if app.map_or(sent.any(), |app| app.sha256 == bundled.sha256) =>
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

    /// A refusal that answers the Begin of `sending_run` (the Device daemon
    /// has handled one Begin more than when the run started).
    fn refused(reason: RefusedReason, app: Option<PackageIdentity>) -> UpdateStatus {
        UpdateStatus {
            app_update: AppUpdateState::Refused { reason, app },
            begins: 1,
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
            begins: 1,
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
            shown(&bundled(NEW, 2), &status, Sent::Yes),
            AppUpdateProgress::Sending {
                version: NEW,
                percent: Percent::MAX
            }
        );
    }

    #[test]
    fn a_connection_that_ends_after_the_end_was_sent_shows_nothing_more() {
        let updates = AppUpdates::new(Some(package_of(1024)));
        let mut run = sending_run(&updates);
        while run.next_part().is_some() {}
        run.status(&UpdateStatus {
            app_update: AppUpdateState::Receiving,
            ..running(OLD, 1)
        });
        assert!(matches!(
            *updates.progress().borrow(),
            AppUpdateProgress::Sending {
                percent: Percent::MAX,
                ..
            }
        ));

        drop(run);

        assert_eq!(*updates.progress().borrow(), AppUpdateProgress::Idle);
    }

    #[test]
    fn a_connection_that_ends_while_checking_shows_nothing_more() {
        let updates = AppUpdates::new(Some(package_of(1024)));
        let mut run = sending_run(&updates);
        while run.next_part().is_some() {}
        run.status(&UpdateStatus {
            app_update: AppUpdateState::Trial {
                app: updates.bundled().unwrap().identity(),
            },
            ..running(OLD, 1)
        });
        assert!(matches!(
            *updates.progress().borrow(),
            AppUpdateProgress::Checking { .. }
        ));

        drop(run);

        assert_eq!(*updates.progress().borrow(), AppUpdateProgress::Idle);
    }

    #[test]
    fn a_connection_that_ends_keeps_a_finished_or_failed_update_shown() {
        let updates = AppUpdates::new(Some(package_of(1024)));
        let mut run = sending_run(&updates);
        while run.next_part().is_some() {}
        run.status(&running(NEW, 2));
        run.status(&UpdateStatus {
            app_update: AppUpdateState::RolledBack {
                app: updates.bundled().unwrap().identity(),
                reason: RollbackReason::Crashed,
            },
            ..running(OLD, 1)
        });
        let failed = *updates.progress().borrow();
        assert!(matches!(failed, AppUpdateProgress::Failed { .. }));

        drop(run);

        assert_eq!(*updates.progress().borrow(), failed);
    }

    /// The package file of `package_of(payload_len)` as bytes, for a test to
    /// damage.
    fn file_of(payload_len: usize) -> Vec<u8> {
        let payload = (0..payload_len).map(|i| (i % 251) as u8).collect();
        let info = app_package::AppInfo {
            version: NEW,
            target: "aarch64-unknown-linux-musl".to_owned(),
            local_protocol: protocol::local::LOCAL_PROTOCOL_VERSION,
        };
        let key = app_package::SigningKey::from_bytes(&[7; 32]);
        let mut file = Vec::new();
        Package::build(payload, info, &key)
            .write_to(&mut file)
            .unwrap();
        file
    }

    fn bundling(file: &[u8]) -> Result<BundledApp, BundledAppError> {
        BundledApp::new(Package::read_from(file).unwrap())
    }

    #[test]
    fn an_intact_package_file_can_be_bundled() {
        assert!(bundling(&file_of(5000)).is_ok());
    }

    #[test]
    fn a_package_whose_payload_is_cut_short_cannot_be_bundled() {
        let mut file = file_of(5000);
        file.truncate(file.len() - 10);
        assert!(matches!(bundling(&file), Err(BundledAppError::Damaged(_))));
    }

    #[test]
    fn a_package_with_bytes_after_its_payload_cannot_be_bundled() {
        let mut file = file_of(5000);
        file.extend_from_slice(b"trailing");
        assert!(matches!(bundling(&file), Err(BundledAppError::Damaged(_))));
    }

    #[test]
    fn a_package_whose_payload_has_another_hash_cannot_be_bundled() {
        let mut file = file_of(5000);
        let last = file.len() - 1;
        file[last] ^= 1;
        assert!(matches!(bundling(&file), Err(BundledAppError::Damaged(_))));
    }

    #[test]
    fn a_package_larger_than_a_device_takes_cannot_be_bundled() {
        let file = file_of(usize::try_from(app_package::MAX_PAYLOAD_LEN).unwrap() + 1);
        assert!(matches!(bundling(&file), Err(BundledAppError::Damaged(_))));
    }

    fn progress_of(updates: &AppUpdates) -> AppUpdateProgress {
        *updates.progress().borrow()
    }

    #[test]
    fn a_refusal_from_before_the_begin_does_not_end_the_sending() {
        // The Device still shows the refusal of an earlier try (`Storage`, of
        // this very package) when the new run starts, and repeats it as other
        // fields change before it has handled the Begin.
        let bundled = package_of(1024);
        let updates = AppUpdates::new(Some(bundled.clone()));
        let mut run = updates.run();
        let old_refusal = UpdateStatus {
            app_update: AppUpdateState::Refused {
                reason: RefusedReason::Storage,
                app: Some(bundled.identity()),
            },
            begins: 4,
            ..running(OLD, 1)
        };
        run.status(&old_refusal);
        assert!(run.sending());

        run.status(&UpdateStatus {
            installed_app: Some(app(OLD, 8)),
            ..old_refusal.clone()
        });
        assert!(run.sending(), "the refusal repeated, not answered");
        assert_eq!(
            progress_of(&updates),
            AppUpdateProgress::Sending {
                version: NEW,
                percent: Percent::MIN
            }
        );

        run.status(&UpdateStatus {
            app_update: AppUpdateState::Receiving,
            ..old_refusal
        });
        assert!(run.sending());
        assert_eq!(
            progress_of(&updates),
            AppUpdateProgress::Sending {
                version: NEW,
                percent: Percent::MIN
            },
            "not all sent: the run is not over"
        );
    }

    #[test]
    fn the_first_status_after_the_begin_that_refuses_ends_the_sending_for_good() {
        let bundled = package_of(1024);
        let updates = AppUpdates::new(Some(bundled.clone()));
        let mut run = sending_run(&updates);
        run.status(&refused(RefusedReason::Storage, Some(bundled.identity())));
        assert!(!run.sending());
        assert!(matches!(
            progress_of(&updates),
            AppUpdateProgress::Failed { .. }
        ));

        // The Device daemon then holds a half transfer: not "all sent".
        run.status(&UpdateStatus {
            app_update: AppUpdateState::Receiving,
            begins: 1,
            ..running(OLD, 1)
        });

        assert_eq!(progress_of(&updates), AppUpdateProgress::Idle);
    }

    #[test]
    fn a_refusal_that_comes_with_a_later_chunk_ends_the_sending() {
        // A chunk that cannot be stored is refused without a Begin: `begins`
        // stays where the answer to this run's Begin left it.
        let bundled = package_of(1024);
        let updates = AppUpdates::new(Some(bundled.clone()));
        let mut run = sending_run(&updates);
        run.status(&UpdateStatus {
            app_update: AppUpdateState::Receiving,
            begins: 1,
            ..running(OLD, 1)
        });
        assert!(run.sending());

        run.status(&refused(RefusedReason::Storage, Some(bundled.identity())));

        assert!(!run.sending());
    }

    #[test]
    fn an_app_update_on_trial_that_is_not_the_bundled_one_ends_the_sending() {
        // Another Tray app got its Device app in first.
        let updates = AppUpdates::new(Some(package_of(1024)));
        let mut run = sending_run(&updates);
        run.status(&UpdateStatus {
            app_update: AppUpdateState::Trial { app: app(NEW, 99) },
            begins: 1,
            ..running(NEW, 99)
        });
        assert!(!run.sending());
    }

    #[test]
    fn an_os_update_that_is_installed_or_on_trial_ends_the_sending() {
        for os_update in [
            OsUpdateState::Installed { os: app(NEW, 9) },
            OsUpdateState::Trial { os: app(NEW, 9) },
        ] {
            let updates = AppUpdates::new(Some(package_of(1024)));
            let mut run = sending_run(&updates);
            run.status(&UpdateStatus {
                os_update,
                begins: 1,
                ..running(OLD, 1)
            });
            assert!(!run.sending(), "{os_update:?}");
        }
    }
}
