//! The self-update service: one task that owns the [`Policy`], tells it what
//! the handles, the updater's background work and the clock say, carries out
//! its decisions and shows the state.

use super::commands::{SelfUpdateState, SelfUpdateView};
use super::{DeviceUpdates, Input, PendingStore, Release, Updater, UpdaterError};
use protocol::{Percent, SoftwareVersion};
use std::sync::Arc;
use tokio::sync::{mpsc, watch};
use tokio::task::AbortHandle;
use tokio::time::{Instant, MissedTickBehavior};
use tray_core::self_update::{
    CHECK_INTERVAL, CheckOutcome, Decision, Event, FailedStep, Policy, Startup, State,
};

/// What the updater's background work reports to the service.
pub(super) enum Job {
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

/// The download under way: which one, how to stop it, and the release it
/// downloads.
struct Download {
    id: u64,
    task: AbortHandle,
    release: Release,
}

/// Something that went wrong: the event that tells the policy, and one short
/// sentence for the settings window (the details go to the log).
struct Failure {
    event: Event,
    message: String,
}

pub(super) struct Service<U> {
    updater: Arc<U>,
    pending: PendingStore,
    policy: Policy,
    devices: DeviceUpdates,
    view: watch::Sender<SelfUpdateView>,
    /// Given to the background work, which reports through it.
    jobs: mpsc::UnboundedSender<Job>,
    /// The release a check has just found, while the policy decides whether
    /// to download it.
    found: Option<Release>,
    download: Option<Download>,
    next_download: u64,
    /// Why the policy failed, shown while it is [`State::Failed`].
    failure: String,
}

impl<U: Updater> Service<U> {
    /// The service of a Tray app `running` that has just started, with the
    /// start's decisions carried out (a pending update installs here), and
    /// the receiving end of its background work.
    pub(super) async fn start(
        updater: U,
        pending: PendingStore,
        running: SoftwareVersion,
        checks: bool,
        devices: DeviceUpdates,
    ) -> (Self, mpsc::UnboundedReceiver<Job>) {
        let attempted = pending.attempted();
        let (policy, decisions) = Policy::start(Startup {
            running,
            checks,
            pending: pending.load().map(|release| release.version()),
            attempted,
            sending: devices.sending(),
        });
        let failure = match (policy.state(), attempted) {
            (State::Failed(FailedStep::Install), Some(version)) => {
                tracing::warn!(%version, "the Tray app update did not install");
                did_not_install(version)
            }
            _ => String::new(),
        };
        let (view, _) = watch::channel(SelfUpdateView {
            running: running.to_string(),
            state: SelfUpdateState::of(&policy, &failure),
        });
        let (jobs, received) = mpsc::unbounded_channel();
        let mut service = Self {
            updater: Arc::new(updater),
            pending,
            policy,
            devices,
            view,
            jobs,
            found: None,
            download: None,
            next_download: 0,
            failure,
        };
        service.apply(decisions).await;
        (service, received)
    }

    /// The state, now and as it changes.
    pub(super) fn view(&self) -> watch::Receiver<SelfUpdateView> {
        self.view.subscribe()
    }

    /// Handles what the handles, the background work and the Device updates
    /// say, and ticks, until every handle is gone.
    pub(super) async fn run(
        mut self,
        mut inputs: mpsc::UnboundedReceiver<Input>,
        mut jobs: mpsc::UnboundedReceiver<Job>,
    ) {
        // The start has checked already.
        let mut ticks = tokio::time::interval_at(Instant::now() + CHECK_INTERVAL, CHECK_INTERVAL);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // Only to show whether "Install now" would install: the click reads
        // the Device updates itself.
        let mut devices = self.devices.clone();
        let (mut app_followed, mut os_followed) = (true, true);
        loop {
            tokio::select! {
                input = inputs.recv() => match input {
                    Some(input) => self.input(input).await,
                    None => break,
                },
                Some(job) = jobs.recv() => self.job(job).await,
                _ = ticks.tick() => self.feed(Event::Tick).await,
                changed = devices.app.changed(), if app_followed => {
                    app_followed = changed.is_ok();
                    self.feed(Event::DeviceUpdateSending(self.devices.sending())).await;
                }
                changed = devices.os.changed(), if os_followed => {
                    os_followed = changed.is_ok();
                    self.feed(Event::DeviceUpdateSending(self.devices.sending())).await;
                }
            }
        }
        self.cancel_download();
    }

    pub(super) async fn input(&mut self, input: Input) {
        match input {
            Input::CheckNow => self.feed(Event::CheckNow).await,
            Input::InstallNow => {
                // Read at the click: a Device update that has just started
                // counts.
                self.feed(Event::DeviceUpdateSending(self.devices.sending()))
                    .await;
                self.feed(Event::InstallClicked).await;
            }
            Input::ChecksToggled(checks) => self.feed(Event::ChecksToggled(checks)).await,
        }
    }

    pub(super) async fn job(&mut self, job: Job) {
        match job {
            Job::Checked(Ok(Some(release))) => {
                let version = release.version();
                self.found = Some(release);
                self.feed(Event::CheckResult(CheckOutcome::Newer(version)))
                    .await;
                // Not downloaded: not newer, or a check nobody waited for.
                self.found = None;
            }
            Job::Checked(Ok(None)) => {
                self.feed(Event::CheckResult(CheckOutcome::UpToDate)).await;
            }
            Job::Checked(Err(error)) => {
                tracing::warn!(%error, "cannot check for a Tray app update");
                self.fail(Failure {
                    event: Event::CheckResult(CheckOutcome::Error),
                    message: "Could not check for updates.".to_owned(),
                })
                .await;
            }
            Job::Progress { id, percent } => {
                if self
                    .download
                    .as_ref()
                    .is_some_and(|download| download.id == id)
                {
                    self.feed(Event::DownloadProgress(percent)).await;
                }
            }
            Job::Downloaded { id, result } => {
                // Nothing when it is from a cancelled download.
                if let Some(download) = self.download.take_if(|download| download.id == id) {
                    self.downloaded(download.release, result).await;
                }
            }
        }
    }

    /// Keeps a finished download as the pending update.
    async fn downloaded(&mut self, release: Release, result: Result<Vec<u8>, UpdaterError>) {
        let version = release.version();
        let stored = match result {
            Ok(installer) => self
                .pending
                .store(release, installer)
                .await
                .map_err(|error| format!("cannot keep the downloaded update: {error}")),
            Err(error) => Err(error.to_string()),
        };
        match stored {
            Ok(()) => {
                tracing::info!(%version, "Tray app update downloaded");
                self.feed(Event::DownloadDone).await;
            }
            Err(error) => {
                tracing::warn!(%error, %version, "cannot download the Tray app update");
                self.pending.discard();
                self.fail(Failure {
                    event: Event::DownloadFailed,
                    message: format!("Could not download {version}."),
                })
                .await;
            }
        }
    }

    /// Tells the policy `event`, carries out what it decides and shows the
    /// state.
    async fn feed(&mut self, event: Event) {
        let decisions = self.policy.handle(event);
        self.apply(decisions).await;
    }

    /// Like [`feed`](Self::feed), for an event that may fail the policy.
    async fn fail(&mut self, failure: Failure) {
        let decisions = self.hear(failure);
        self.apply(decisions).await;
    }

    /// Tells the policy about `failure`; its message is kept when the policy
    /// fails on it (it may be ignored: a check nobody waits for).
    fn hear(&mut self, failure: Failure) -> Vec<Decision> {
        let failed = |policy: &Policy| matches!(policy.state(), State::Failed(_));
        let was_failed = failed(&self.policy);
        let decisions = self.policy.handle(failure.event);
        if !was_failed && failed(&self.policy) {
            self.failure = failure.message;
        }
        decisions
    }

    /// Carries out `decisions`, then what the policy decides about a failure
    /// in carrying them out, and shows the state.
    async fn apply(&mut self, mut decisions: Vec<Decision>) {
        while let Some(failure) = self.carry_out(decisions).await {
            decisions = self.hear(failure);
        }
        self.show();
    }

    /// Carries out `decisions` in order. A failure is returned, to be told
    /// to the policy once they are all carried out.
    async fn carry_out(&mut self, decisions: Vec<Decision>) -> Option<Failure> {
        let mut failure = None;
        for decision in decisions {
            match decision {
                Decision::Check => self.check(),
                // The policy decides a download only on the check result
                // that found the release.
                Decision::Download(_) => {
                    if let Some(release) = self.found.take() {
                        self.start_download(release);
                    }
                }
                Decision::CancelDownload => {
                    self.cancel_download();
                    self.pending.discard();
                }
                Decision::DiscardPending => self.pending.discard(),
                Decision::ForgetAttempt => self.pending.forget_attempt(),
                Decision::InstallNow | Decision::InstallAtStart => failure = self.install().await,
            }
        }
        failure
    }

    fn show(&self) {
        let state = SelfUpdateState::of(&self.policy, &self.failure);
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

    fn start_download(&mut self, release: Release) {
        self.cancel_download();
        let id = self.next_download;
        self.next_download += 1;
        let updater = Arc::clone(&self.updater);
        let jobs = self.jobs.clone();
        let downloading = release.clone();
        let task = tokio::spawn(async move {
            let progress = |percent| {
                let _ = jobs.send(Job::Progress { id, percent });
            };
            let result = updater.download(&downloading, progress).await;
            let _ = jobs.send(Job::Downloaded { id, result });
        });
        self.download = Some(Download {
            id,
            task: task.abort_handle(),
            release,
        });
    }

    fn cancel_download(&mut self) {
        if let Some(download) = self.download.take() {
            download.task.abort();
        }
    }

    /// Consumes the pending update and records the attempt, then launches
    /// its installer: on success the process ends here. Anything else is a
    /// failure.
    async fn install(&mut self) -> Option<Failure> {
        let (error, message) = match self.pending.take().await {
            Ok(Some((release, installer))) => {
                let version = release.version();
                tracing::info!(%version, "installing the Tray app update");
                match self.updater.install(&release, installer) {
                    // Only a fake gets here: the process is ending.
                    Ok(()) => return None,
                    Err(error) => (error.to_string(), did_not_install(version)),
                }
            }
            Ok(None) => (
                "no update is pending".to_owned(),
                "The downloaded update is gone.".to_owned(),
            ),
            Err(error) => (
                format!("cannot read the pending update: {error}"),
                "Could not use the downloaded update.".to_owned(),
            ),
        };
        tracing::error!(%error, "cannot install the Tray app update");
        Some(Failure {
            event: Event::InstallFailed,
            message,
        })
    }
}

fn did_not_install(version: SoftwareVersion) -> String {
    format!("The update to {version} did not install.")
}
