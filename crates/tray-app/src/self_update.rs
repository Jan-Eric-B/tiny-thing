//! The Tray app's own updates (ticket 16): the service that carries out the
//! decisions of [`tray_core::self_update::Policy`] with an [`Updater`], keeps
//! the pending update ([`PendingStore`]), and the settings window's commands
//! for it.
//!
//! The service owns the policy. It checks at start and every
//! [`CHECK_INTERVAL`] (while checks are on), downloads a newer release in the
//! background, keeps it as the pending update and installs it on "Install
//! now" or at the next start, which happens in [`start`] before it returns,
//! so before the shell shows anything. Installing consumes the pending update
//! first ([`PendingStore::take`]): an installer that fails never runs again at
//! every start. Nothing installs while a Device update is being sent
//! ([`SelfUpdate::follow_device_updates`]).
//!
//! The updater is behind the [`Updater`] trait: the real one is the Tauri
//! updater plugin ([`tauri_updater`]), the tests use a fake.

mod pending;
pub mod tauri_updater;

pub use pending::PendingStore;

use crate::commands::CommandError;
use protocol::{Percent, SoftwareVersion};
use serde::Serialize;
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use tauri::ipc::Channel;
use tauri::{State as Managed, WebviewWindow, WindowEvent};
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::AbortHandle;
use tokio::time::{Instant, MissedTickBehavior};
use tray_core::app_update::AppUpdateProgress;
use tray_core::self_update::{CHECK_INTERVAL, CheckOutcome, Decision, Event, Policy, State};

/// A release GitHub Releases offers: its version, and the release manifest
/// (`latest.json`) that names the installer and holds its signature.
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: SoftwareVersion,
    pub manifest: serde_json::Value,
}

/// Why the updater could not check, download or install.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct UpdaterError(pub String);

/// What checks, downloads and installs the Tray app's updates.
pub trait Updater: Send + Sync + 'static {
    /// Asks for a release newer than the running version: `None` when there
    /// is none.
    fn check(&self) -> impl Future<Output = Result<Option<Release>, UpdaterError>> + Send;

    /// Downloads the installer of `release` and checks its signature,
    /// calling `progress` as the share downloaded grows.
    fn download(
        &self,
        release: &Release,
        progress: impl FnMut(Percent) + Send,
    ) -> impl Future<Output = Result<Vec<u8>, UpdaterError>> + Send;

    /// Checks `installer`'s signature against `release` and launches it. On
    /// success the process ends (the installer restarts the Tray app), so
    /// `Ok` is only seen by a fake; an error says why it was not launched.
    fn install(&self, release: &Release, installer: Vec<u8>) -> Result<(), UpdaterError>;
}

/// Where the Tray app's own update stands, as the settings window shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfUpdateView {
    /// The running version of the Tray app.
    pub running: String,
    pub state: SelfUpdateState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SelfUpdateState {
    /// This build does not update itself: a debug build, or one built
    /// without the release configuration (no updater key).
    Unavailable,
    /// Checks are off and nothing was asked.
    Idle,
    Checking,
    UpToDate,
    Downloading {
        version: String,
        percent: u8,
    },
    /// Downloaded; installs on "Install now" or at the next start.
    /// `can_install` is false while a Device update is being sent.
    Ready {
        version: String,
        can_install: bool,
    },
    /// The installer is being launched; the Tray app ends and restarts.
    Installing {
        version: String,
    },
    /// The last check, download or install failed; the next tick or "Check
    /// now" tries again.
    Failed,
}

/// Why a self-update command did nothing.
#[derive(Debug, thiserror::Error)]
#[error("this build of TinyThing does not update itself")]
pub struct Unavailable;

/// The handle of the self-update service: what the commands and the shell
/// tell it, and the state it shows. Dropping every handle ends the service.
#[derive(Debug, Clone)]
pub struct SelfUpdate {
    inputs: Option<mpsc::UnboundedSender<Input>>,
    view: watch::Receiver<SelfUpdateView>,
}

/// What the handle tells the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Input {
    CheckNow,
    InstallNow,
    ChecksToggled(bool),
    DeviceUpdateSending(bool),
}

impl SelfUpdate {
    /// The handle of a build that does not update itself: it shows
    /// [`SelfUpdateState::Unavailable`] and its commands fail.
    pub fn unavailable(running: SoftwareVersion) -> Self {
        let (_, view) = watch::channel(SelfUpdateView {
            running: running.to_string(),
            state: SelfUpdateState::Unavailable,
        });
        Self { inputs: None, view }
    }

    /// The state, now and as it changes.
    pub fn view(&self) -> watch::Receiver<SelfUpdateView> {
        self.view.clone()
    }

    /// "Check now": works with checks off too.
    pub fn check_now(&self) -> Result<(), Unavailable> {
        self.send(Input::CheckNow)
    }

    /// "Install now": installs a downloaded update unless a Device update is
    /// being sent; the Tray app then ends and the installer restarts it.
    pub fn install_now(&self) -> Result<(), Unavailable> {
        self.send(Input::InstallNow)
    }

    /// The user turned the update checks on or off.
    pub fn checks_toggled(&self, checks: bool) {
        // A build that does not update itself has nothing to turn off.
        let _ = self.send(Input::ChecksToggled(checks));
    }

    /// Follows the App update `progress` of the connection, so nothing
    /// installs while a Device update is being sent. Must be called inside a
    /// Tokio runtime.
    pub fn follow_device_updates(&self, progress: watch::Receiver<AppUpdateProgress>) {
        let Some(inputs) = self.inputs.clone() else {
            return;
        };
        tokio::spawn(follow_device_updates(progress, inputs));
    }

    fn send(&self, input: Input) -> Result<(), Unavailable> {
        let inputs = self.inputs.as_ref().ok_or(Unavailable)?;
        // A service that has ended (the Tray app quits) hears nothing more.
        let _ = inputs.send(input);
        Ok(())
    }
}

/// Whether `progress` means a Device update is being sent to the Device, so
/// the Tray app must not quit for an install. The one place that reads it:
/// an OS update (ticket 14) belongs here too once the connection reports one.
pub fn device_update_sending(progress: &AppUpdateProgress) -> bool {
    matches!(progress, AppUpdateProgress::Sending { .. })
}

async fn follow_device_updates(
    mut progress: watch::Receiver<AppUpdateProgress>,
    inputs: mpsc::UnboundedSender<Input>,
) {
    let mut last = false;
    loop {
        let sending = device_update_sending(&progress.borrow_and_update());
        if sending != last {
            last = sending;
            if inputs.send(Input::DeviceUpdateSending(sending)).is_err() {
                return;
            }
        }
        if progress.changed().await.is_err() {
            return;
        }
    }
}

/// Starts the self-update service for the Tray app `running`, with update
/// checks on or off (`checks`) and the pending update in `pending`. A pending
/// update that is newer than `running` installs before this returns: on
/// success the process ends there. Must be called inside a Tokio runtime.
pub fn start<U: Updater>(
    updater: U,
    pending: PendingStore,
    running: SoftwareVersion,
    checks: bool,
) -> SelfUpdate {
    let (policy, decisions) = Policy::start(running, checks, pending.load().map(|r| r.version));
    let (view_sender, view) = watch::channel(SelfUpdateView {
        running: running.to_string(),
        state: view_state(&policy),
    });
    let (job_sender, jobs) = mpsc::unbounded_channel();
    let mut service = Service {
        updater: Arc::new(updater),
        pending,
        policy,
        view: view_sender,
        jobs: job_sender,
        found: None,
        download: None,
        next_download: 0,
    };
    service.carry_out(decisions);
    let (inputs, received) = mpsc::unbounded_channel();
    tokio::spawn(service.run(received, jobs));
    SelfUpdate {
        inputs: Some(inputs),
        view,
    }
}

/// What the updater's background work reports to the service.
enum Job {
    Checked(Result<Option<Release>, UpdaterError>),
    /// Download `id` got this far.
    Progress {
        id: u64,
        percent: Percent,
    },
    /// Download `id` ended.
    Downloaded {
        id: u64,
        result: Result<Vec<u8>, UpdaterError>,
    },
}

/// The download under way: which one, and how to stop it.
struct Download {
    id: u64,
    task: AbortHandle,
}

struct Service<U> {
    updater: Arc<U>,
    pending: PendingStore,
    policy: Policy,
    view: watch::Sender<SelfUpdateView>,
    /// Given to the background work, which reports through it.
    jobs: mpsc::UnboundedSender<Job>,
    /// The release the last check found, to download.
    found: Option<Release>,
    download: Option<Download>,
    next_download: u64,
}

impl<U: Updater> Service<U> {
    /// Handles what the handles and the background work say, and ticks,
    /// until every handle is gone.
    async fn run(
        mut self,
        mut inputs: mpsc::UnboundedReceiver<Input>,
        mut jobs: mpsc::UnboundedReceiver<Job>,
    ) {
        // The start has checked already.
        let mut ticks = tokio::time::interval_at(Instant::now() + CHECK_INTERVAL, CHECK_INTERVAL);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                input = inputs.recv() => match input {
                    Some(input) => self.input(input),
                    None => break,
                },
                Some(job) = jobs.recv() => self.job(job),
                _ = ticks.tick() => self.feed(Event::Tick),
            }
        }
        if let Some(download) = self.download.take() {
            download.task.abort();
        }
    }

    fn input(&mut self, input: Input) {
        let event = match input {
            Input::CheckNow => Event::CheckNow,
            Input::InstallNow => Event::InstallClicked,
            Input::ChecksToggled(checks) => Event::ChecksToggled(checks),
            Input::DeviceUpdateSending(sending) => Event::DeviceUpdateSending(sending),
        };
        self.feed(event);
    }

    fn job(&mut self, job: Job) {
        match job {
            Job::Checked(Ok(Some(release))) => {
                let version = release.version;
                self.found = Some(release);
                self.feed(Event::CheckResult(CheckOutcome::Newer(version)));
            }
            Job::Checked(Ok(None)) => self.feed(Event::CheckResult(CheckOutcome::UpToDate)),
            Job::Checked(Err(error)) => {
                tracing::warn!(%error, "cannot check for a Tray app update");
                self.feed(Event::CheckResult(CheckOutcome::Error));
            }
            Job::Progress { id, percent } if self.is_current(id) => {
                self.feed(Event::DownloadProgress(percent));
            }
            Job::Downloaded { id, result } if self.is_current(id) => {
                self.download = None;
                self.downloaded(result);
            }
            // From a download that was cancelled.
            Job::Progress { .. } | Job::Downloaded { .. } => {}
        }
    }

    fn is_current(&self, id: u64) -> bool {
        self.download
            .as_ref()
            .is_some_and(|download| download.id == id)
    }

    /// Keeps a finished download as the pending update.
    fn downloaded(&mut self, result: Result<Vec<u8>, UpdaterError>) {
        let stored = match (result, self.found.take()) {
            (Ok(installer), Some(release)) => self
                .pending
                .store(&release, &installer)
                .map(|()| release.version)
                .map_err(|error| format!("cannot keep the downloaded update: {error}")),
            (Ok(_), None) => Err("no release was found to download".to_owned()),
            (Err(error), _) => Err(error.to_string()),
        };
        match stored {
            Ok(version) => {
                tracing::info!(%version, "Tray app update downloaded");
                self.feed(Event::DownloadDone);
            }
            Err(error) => {
                tracing::warn!(%error, "cannot download the Tray app update");
                self.pending.discard();
                self.feed(Event::DownloadFailed);
            }
        }
    }

    /// Tells the policy `event`, carries out what it decides and shows the
    /// state.
    fn feed(&mut self, event: Event) {
        let decisions = self.policy.handle(event);
        self.carry_out(decisions);
    }

    fn carry_out(&mut self, decisions: Vec<Decision>) {
        for decision in decisions {
            match decision {
                Decision::Check => self.check(),
                Decision::Download(version) => self.start_download(version),
                Decision::CancelDownload => {
                    if let Some(download) = self.download.take() {
                        download.task.abort();
                    }
                    self.found = None;
                    self.pending.discard();
                }
                Decision::DiscardPending => self.pending.discard(),
                Decision::InstallNow | Decision::InstallAtStart => self.install(),
            }
        }
        let state = view_state(&self.policy);
        self.view.send_if_modified(|view| {
            let changed = view.state != state;
            view.state = state;
            changed
        });
    }

    fn check(&mut self) {
        let updater = Arc::clone(&self.updater);
        let jobs = self.jobs.clone();
        tokio::spawn(async move {
            let _ = jobs.send(Job::Checked(updater.check().await));
        });
    }

    fn start_download(&mut self, version: SoftwareVersion) {
        let Some(release) = self.found.clone().filter(|found| found.version == version) else {
            tracing::error!(%version, "asked to download a release no check found");
            self.feed(Event::DownloadFailed);
            return;
        };
        if let Some(download) = self.download.take() {
            download.task.abort();
        }
        let id = self.next_download;
        self.next_download += 1;
        let updater = Arc::clone(&self.updater);
        let jobs = self.jobs.clone();
        let task = tokio::spawn(async move {
            let progress = |percent| {
                let _ = jobs.send(Job::Progress { id, percent });
            };
            let result = updater.download(&release, progress).await;
            let _ = jobs.send(Job::Downloaded { id, result });
        });
        self.download = Some(Download {
            id,
            task: task.abort_handle(),
        });
    }

    /// Consumes the pending update, then launches its installer: on success
    /// the process ends here. Anything else is an [`Event::InstallFailed`].
    fn install(&mut self) {
        let error = match self.pending.take() {
            Ok(Some((release, installer))) => {
                tracing::info!(version = %release.version, "installing the Tray app update");
                match self.updater.install(&release, installer) {
                    // Only a fake gets here: the process is ending.
                    Ok(()) => return,
                    Err(error) => error.to_string(),
                }
            }
            Ok(None) => "no update is pending".to_owned(),
            Err(error) => format!("cannot read the pending update: {error}"),
        };
        tracing::error!(%error, "cannot install the Tray app update");
        self.feed(Event::InstallFailed);
    }
}

/// The policy's state as the settings window shows it.
fn view_state(policy: &Policy) -> SelfUpdateState {
    match policy.state() {
        State::Idle => SelfUpdateState::Idle,
        State::Checking => SelfUpdateState::Checking,
        State::UpToDate => SelfUpdateState::UpToDate,
        State::Downloading { version, progress } => SelfUpdateState::Downloading {
            version: version.to_string(),
            percent: progress.get(),
        },
        State::Ready(version) => SelfUpdateState::Ready {
            version: version.to_string(),
            can_install: policy.can_install(),
        },
        State::Installing(version) => SelfUpdateState::Installing {
            version: version.to_string(),
        },
        State::Failed => SelfUpdateState::Failed,
    }
}

/// Sends the self-update state through `on_update` at once and on every
/// change, until the settings window is destroyed. P4b's Settings section and
/// tray menu item follow it.
#[tauri::command]
pub async fn watch_self_update(
    window: WebviewWindow,
    self_update: Managed<'_, SelfUpdate>,
    on_update: Channel<SelfUpdateView>,
) -> Result<(), CommandError> {
    let destroyed = Arc::new(Notify::new());
    window.on_window_event({
        let destroyed = Arc::clone(&destroyed);
        move |event| {
            if matches!(event, WindowEvent::Destroyed) {
                destroyed.notify_one();
            }
        }
    });
    stream_view(
        self_update.view(),
        |view| on_update.send(view).is_ok(),
        destroyed.notified(),
    )
    .await;
    Ok(())
}

/// "Check now" (works with checks off too); what it finds shows in
/// [`watch_self_update`].
#[tauri::command]
pub async fn check_now(self_update: Managed<'_, SelfUpdate>) -> Result<(), CommandError> {
    Ok(self_update.check_now()?)
}

/// "Install now": installs the downloaded update unless a Device update is
/// being sent (then nothing happens; the state says `canInstall: false`).
/// The Tray app ends and the installer restarts it.
#[tauri::command]
pub async fn install_now(self_update: Managed<'_, SelfUpdate>) -> Result<(), CommandError> {
    Ok(self_update.install_now()?)
}

/// Calls `send` with the view now and on every change, until `send` returns
/// false, `gone` completes or the service has ended.
async fn stream_view(
    mut view: watch::Receiver<SelfUpdateView>,
    mut send: impl FnMut(SelfUpdateView) -> bool,
    gone: impl Future<Output = ()>,
) {
    let mut gone = pin!(gone);
    loop {
        let current = view.borrow_and_update().clone();
        if !send(current) {
            return;
        }
        tokio::select! {
            () = &mut gone => return,
            changed = view.changed() => {
                if changed.is_err() {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::pending::tests::{Folder, release};
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    const RUNNING: SoftwareVersion = SoftwareVersion::new(0, 2, 0);
    const NEWER: SoftwareVersion = SoftwareVersion::new(0, 3, 0);

    type CheckReply = Result<Option<Release>, UpdaterError>;

    /// One step of a fake download.
    enum Step {
        Progress(u8),
        Done(Result<Vec<u8>, UpdaterError>),
    }

    /// An install the fake was asked for, with the files the pending folder
    /// held at that moment.
    #[derive(Debug, PartialEq)]
    struct Installed {
        version: SoftwareVersion,
        installer: Vec<u8>,
        pending_files: Vec<String>,
    }

    /// An updater whose checks and downloads answer what the test sends
    /// through its [`Script`].
    struct Fake {
        checks: tokio::sync::Mutex<mpsc::UnboundedReceiver<CheckReply>>,
        steps: tokio::sync::Mutex<mpsc::UnboundedReceiver<Step>>,
        checked: Arc<AtomicUsize>,
        installs: Arc<Mutex<Vec<Installed>>>,
        install_fails: bool,
        pending_folder: Arc<Folder>,
    }

    struct Script {
        checks: mpsc::UnboundedSender<CheckReply>,
        steps: mpsc::UnboundedSender<Step>,
        checked: Arc<AtomicUsize>,
        installs: Arc<Mutex<Vec<Installed>>>,
    }

    impl Script {
        fn check(&self, reply: CheckReply) {
            self.checks.send(reply).unwrap();
        }

        fn progress(&self, percent: u8) {
            self.steps.send(Step::Progress(percent)).unwrap();
        }

        fn done(&self, result: Result<Vec<u8>, UpdaterError>) {
            self.steps.send(Step::Done(result)).unwrap();
        }

        fn checked(&self) -> usize {
            self.checked.load(Ordering::SeqCst)
        }

        fn installs(&self) -> Vec<Installed> {
            std::mem::take(&mut *self.installs.lock().unwrap())
        }
    }

    fn fake(folder: &Arc<Folder>, install_fails: bool) -> (Fake, Script) {
        let (checks, check_replies) = mpsc::unbounded_channel();
        let (steps, step_replies) = mpsc::unbounded_channel();
        let checked = Arc::new(AtomicUsize::new(0));
        let installs = Arc::new(Mutex::new(Vec::new()));
        (
            Fake {
                checks: tokio::sync::Mutex::new(check_replies),
                steps: tokio::sync::Mutex::new(step_replies),
                checked: Arc::clone(&checked),
                installs: Arc::clone(&installs),
                install_fails,
                pending_folder: Arc::clone(folder),
            },
            Script {
                checks,
                steps,
                checked,
                installs,
            },
        )
    }

    impl Updater for Fake {
        async fn check(&self) -> Result<Option<Release>, UpdaterError> {
            self.checked.fetch_add(1, Ordering::SeqCst);
            let reply = self.checks.lock().await.recv().await;
            reply.unwrap_or_else(|| Err(UpdaterError("the test ended".into())))
        }

        async fn download(
            &self,
            release: &Release,
            mut progress: impl FnMut(Percent) + Send,
        ) -> Result<Vec<u8>, UpdaterError> {
            assert_eq!(release.version, NEWER);
            let mut steps = self.steps.lock().await;
            loop {
                match steps.recv().await {
                    Some(Step::Progress(percent)) => progress(Percent::new(percent).unwrap()),
                    Some(Step::Done(result)) => return result,
                    None => return Err(UpdaterError("the test ended".into())),
                }
            }
        }

        fn install(&self, release: &Release, installer: Vec<u8>) -> Result<(), UpdaterError> {
            self.installs.lock().unwrap().push(Installed {
                version: release.version,
                installer,
                pending_files: self.pending_folder.files(),
            });
            if self.install_fails {
                Err(UpdaterError("the installer did not start".into()))
            } else {
                Ok(())
            }
        }
    }

    /// The service with a fake, started for `RUNNING` in `folder`.
    fn started(folder: &Arc<Folder>, checks: bool, install_fails: bool) -> (SelfUpdate, Script) {
        let (fake, script) = fake(folder, install_fails);
        (start(fake, folder.store(), RUNNING, checks), script)
    }

    fn state(update: &SelfUpdate) -> SelfUpdateState {
        update.view().borrow().state.clone()
    }

    /// Waits until the state is `expected` (failing after a while).
    async fn until(update: &SelfUpdate, expected: SelfUpdateState) {
        let mut view = update.view();
        let reached = tokio::time::timeout(
            Duration::from_secs(5),
            view.wait_for(|v| v.state == expected),
        )
        .await;
        assert!(
            matches!(reached, Ok(Ok(_))),
            "expected {expected:?}, the state is {:?}",
            state(update)
        );
    }

    /// Lets the service and its jobs run until they wait.
    async fn settle() {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }

    fn downloading(percent: u8) -> SelfUpdateState {
        SelfUpdateState::Downloading {
            version: "0.3.0".into(),
            percent,
        }
    }

    fn ready(can_install: bool) -> SelfUpdateState {
        SelfUpdateState::Ready {
            version: "0.3.0".into(),
            can_install,
        }
    }

    fn installing() -> SelfUpdateState {
        SelfUpdateState::Installing {
            version: "0.3.0".into(),
        }
    }

    /// A started service with checks on that has downloaded `NEWER`.
    async fn with_a_ready_update(
        folder: &Arc<Folder>,
        install_fails: bool,
    ) -> (SelfUpdate, Script) {
        let (update, script) = started(folder, true, install_fails);
        script.check(Ok(Some(release(NEWER))));
        script.done(Ok(b"installer".to_vec()));
        until(&update, ready(true)).await;
        (update, script)
    }

    #[tokio::test]
    async fn a_start_with_checks_on_checks() {
        let folder = Arc::new(Folder::new("start-on"));
        let (update, script) = started(&folder, true, false);
        assert_eq!(state(&update), SelfUpdateState::Checking);
        script.check(Ok(None));
        until(&update, SelfUpdateState::UpToDate).await;
        assert_eq!(script.checked(), 1);
    }

    #[tokio::test]
    async fn a_start_with_checks_off_checks_nothing() {
        let folder = Arc::new(Folder::new("start-off"));
        let (update, script) = started(&folder, false, false);
        settle().await;
        assert_eq!(state(&update), SelfUpdateState::Idle);
        assert_eq!(script.checked(), 0);
    }

    #[tokio::test]
    async fn a_newer_release_downloads_in_the_background_and_waits_as_the_pending_update() {
        let folder = Arc::new(Folder::new("download"));
        let (update, script) = started(&folder, true, false);
        script.check(Ok(Some(release(NEWER))));
        until(&update, downloading(0)).await;
        script.progress(40);
        until(&update, downloading(40)).await;
        script.done(Ok(b"installer".to_vec()));
        until(&update, ready(true)).await;
        assert_eq!(folder.store().load(), Some(release(NEWER)));
        // Nothing installs by itself.
        settle().await;
        assert_eq!(script.installs(), []);
    }

    #[tokio::test]
    async fn a_failed_check_fails() {
        let folder = Arc::new(Folder::new("check-failed"));
        let (update, script) = started(&folder, true, false);
        script.check(Err(UpdaterError("offline".into())));
        until(&update, SelfUpdateState::Failed).await;
    }

    #[tokio::test]
    async fn a_failed_download_fails_and_keeps_nothing() {
        let folder = Arc::new(Folder::new("download-failed"));
        let (update, script) = started(&folder, true, false);
        script.check(Ok(Some(release(NEWER))));
        script.done(Err(UpdaterError("bad signature".into())));
        until(&update, SelfUpdateState::Failed).await;
        assert!(folder.files().is_empty());
    }

    #[tokio::test]
    async fn check_now_checks_with_checks_off() {
        let folder = Arc::new(Folder::new("check-now"));
        let (update, script) = started(&folder, false, false);
        update.check_now().unwrap();
        until(&update, SelfUpdateState::Checking).await;
        script.check(Ok(None));
        until(&update, SelfUpdateState::UpToDate).await;
        assert_eq!(script.checked(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn it_checks_again_every_24_hours() {
        let folder = Arc::new(Folder::new("ticks"));
        let (update, script) = started(&folder, true, false);
        script.check(Ok(None));
        until(&update, SelfUpdateState::UpToDate).await;
        tokio::time::advance(CHECK_INTERVAL - Duration::from_secs(1)).await;
        settle().await;
        assert_eq!(script.checked(), 1);
        tokio::time::advance(Duration::from_secs(1)).await;
        until(&update, SelfUpdateState::Checking).await;
        settle().await;
        assert_eq!(script.checked(), 2);
    }

    #[tokio::test]
    async fn a_pending_update_installs_at_start_after_it_is_consumed() {
        let folder = Arc::new(Folder::new("at-start"));
        folder.store().store(&release(NEWER), b"installer").unwrap();
        let (update, script) = started(&folder, true, false);
        // Before `start` returned, so before the shell showed anything.
        assert_eq!(
            script.installs(),
            [Installed {
                version: NEWER,
                installer: b"installer".to_vec(),
                pending_files: Vec::new(),
            }]
        );
        assert_eq!(state(&update), installing());
        settle().await;
        assert_eq!(script.checked(), 0);
    }

    #[tokio::test]
    async fn a_pending_update_installs_at_start_with_checks_off() {
        let folder = Arc::new(Folder::new("at-start-off"));
        folder.store().store(&release(NEWER), b"installer").unwrap();
        let (_update, script) = started(&folder, false, false);
        assert_eq!(script.installs().len(), 1);
    }

    #[tokio::test]
    async fn a_failed_install_at_start_fails_and_leaves_nothing_pending() {
        let folder = Arc::new(Folder::new("at-start-failed"));
        folder.store().store(&release(NEWER), b"installer").unwrap();
        let (update, script) = started(&folder, true, true);
        assert_eq!(script.installs().len(), 1);
        assert_eq!(state(&update), SelfUpdateState::Failed);
        assert!(folder.files().is_empty());
        update.install_now().unwrap();
        settle().await;
        assert_eq!(script.installs(), []);
    }

    #[tokio::test]
    async fn a_pending_update_that_is_not_newer_is_deleted_at_start() {
        let folder = Arc::new(Folder::new("not-newer"));
        folder
            .store()
            .store(&release(RUNNING), b"installer")
            .unwrap();
        let (update, script) = started(&folder, true, false);
        assert!(folder.files().is_empty());
        assert_eq!(state(&update), SelfUpdateState::Checking);
        assert_eq!(script.installs(), []);
    }

    #[tokio::test]
    async fn install_now_consumes_the_update_first_and_ignores_more_clicks() {
        let folder = Arc::new(Folder::new("install-now"));
        let (update, script) = with_a_ready_update(&folder, false).await;
        update.install_now().unwrap();
        update.install_now().unwrap();
        until(&update, installing()).await;
        settle().await;
        assert_eq!(
            script.installs(),
            [Installed {
                version: NEWER,
                installer: b"installer".to_vec(),
                pending_files: Vec::new(),
            }]
        );
    }

    #[tokio::test]
    async fn a_failed_install_fails_and_leaves_nothing_pending() {
        let folder = Arc::new(Folder::new("install-failed"));
        let (update, script) = with_a_ready_update(&folder, true).await;
        update.install_now().unwrap();
        until(&update, SelfUpdateState::Failed).await;
        assert_eq!(script.installs().len(), 1);
        assert!(folder.files().is_empty());
        // The next "Check now" downloads afresh.
        update.check_now().unwrap();
        until(&update, SelfUpdateState::Checking).await;
    }

    #[tokio::test]
    async fn nothing_installs_while_a_device_update_is_sending() {
        let folder = Arc::new(Folder::new("sending"));
        let (update, script) = with_a_ready_update(&folder, false).await;
        let progress = watch::Sender::new(AppUpdateProgress::Idle);
        update.follow_device_updates(progress.subscribe());
        progress.send_replace(AppUpdateProgress::Sending {
            version: NEWER,
            percent: Percent::new(10).unwrap(),
        });
        until(&update, ready(false)).await;
        update.install_now().unwrap();
        settle().await;
        assert_eq!(script.installs(), []);
        assert_eq!(state(&update), ready(false));

        progress.send_replace(AppUpdateProgress::Done { version: NEWER });
        until(&update, ready(true)).await;
        update.install_now().unwrap();
        until(&update, installing()).await;
        assert_eq!(script.installs().len(), 1);
    }

    #[tokio::test]
    async fn turning_checks_off_discards_the_pending_update() {
        let folder = Arc::new(Folder::new("off-ready"));
        let (update, _script) = with_a_ready_update(&folder, false).await;
        update.checks_toggled(false);
        until(&update, SelfUpdateState::Idle).await;
        assert!(folder.files().is_empty());
    }

    #[tokio::test]
    async fn turning_checks_off_cancels_the_download() {
        let folder = Arc::new(Folder::new("off-downloading"));
        let (update, script) = started(&folder, true, false);
        script.check(Ok(Some(release(NEWER))));
        script.progress(30);
        until(&update, downloading(30)).await;
        update.checks_toggled(false);
        until(&update, SelfUpdateState::Idle).await;
        // What the cancelled download would have delivered is not kept.
        script.done(Ok(b"installer".to_vec()));
        settle().await;
        assert_eq!(state(&update), SelfUpdateState::Idle);
        assert!(folder.files().is_empty());
    }

    #[tokio::test]
    async fn turning_checks_on_checks() {
        let folder = Arc::new(Folder::new("on"));
        let (update, script) = started(&folder, false, false);
        update.checks_toggled(true);
        until(&update, SelfUpdateState::Checking).await;
        script.check(Ok(None));
        until(&update, SelfUpdateState::UpToDate).await;
    }

    #[tokio::test]
    async fn a_build_without_updates_says_so_and_refuses_the_commands() {
        let update = SelfUpdate::unavailable(RUNNING);
        assert_eq!(state(&update), SelfUpdateState::Unavailable);
        assert!(update.check_now().is_err());
        assert!(update.install_now().is_err());
        update.checks_toggled(false);
        update.follow_device_updates(watch::Sender::new(AppUpdateProgress::Idle).subscribe());
    }

    #[test]
    fn the_view_serializes_as_the_settings_window_reads_it() {
        let view = SelfUpdateView {
            running: "0.2.0".into(),
            state: ready(true),
        };
        assert_eq!(
            serde_json::to_value(&view).unwrap(),
            serde_json::json!({
                "running": "0.2.0",
                "state": { "kind": "ready", "version": "0.3.0", "canInstall": true }
            })
        );
        assert_eq!(
            serde_json::to_value(downloading(40)).unwrap(),
            serde_json::json!({ "kind": "downloading", "version": "0.3.0", "percent": 40 })
        );
        assert_eq!(
            serde_json::to_value(SelfUpdateState::UpToDate).unwrap(),
            serde_json::json!({ "kind": "upToDate" })
        );
    }

    #[tokio::test]
    async fn the_view_streams_now_and_on_every_change_until_sending_fails() {
        let view = watch::Sender::new(SelfUpdateView {
            running: "0.2.0".into(),
            state: SelfUpdateState::Idle,
        });
        let sent = Mutex::new(Vec::new());
        let streaming = stream_view(
            view.subscribe(),
            |view| {
                let mut sent = sent.lock().unwrap();
                sent.push(view.state);
                sent.len() < 2
            },
            std::future::pending(),
        );
        let changing = async {
            settle().await;
            view.send_modify(|view| view.state = SelfUpdateState::Checking);
            settle().await;
            view.send_modify(|view| view.state = SelfUpdateState::UpToDate);
        };
        tokio::join!(streaming, changing);
        assert_eq!(
            *sent.lock().unwrap(),
            [SelfUpdateState::Idle, SelfUpdateState::Checking]
        );
    }
}
