#![allow(clippy::unwrap_used)]

use super::commands::{FailedStep, SelfUpdateState, SelfUpdateView, stream_view};
use super::pending::tests::{ATTEMPT_FILE, Folder, release};
use super::service::{Job, Service};
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tray_core::self_update::CHECK_INTERVAL;

const RUNNING: SoftwareVersion = SoftwareVersion::new(0, 2, 0);
const NEWER: SoftwareVersion = SoftwareVersion::new(0, 3, 0);

type CheckReply = Result<Option<Release>, UpdaterError>;

/// One step of a fake download.
enum Step {
    Progress(u8),
    Done(Result<Vec<u8>, UpdaterError>),
}

/// An install the fake was asked for, with the files the pending folder held
/// at that moment.
#[derive(Debug, PartialEq)]
struct Installed {
    version: SoftwareVersion,
    installer: Vec<u8>,
    pending_files: Vec<String>,
}

/// An updater whose checks and downloads answer what the test sends through
/// its [`Script`].
struct Fake {
    checks: tokio::sync::Mutex<mpsc::UnboundedReceiver<CheckReply>>,
    steps: tokio::sync::Mutex<mpsc::UnboundedReceiver<Step>>,
    checked: Arc<AtomicUsize>,
    installs: Arc<Mutex<Vec<Installed>>>,
    install_fails: bool,
    pending_folder: std::path::PathBuf,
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

fn fake(folder: &Folder, install_fails: bool) -> (Fake, Script) {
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
            pending_folder: folder.0.clone(),
        },
        Script {
            checks,
            steps,
            checked,
            installs,
        },
    )
}

fn files_in(folder: &std::path::Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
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
        assert_eq!(release.version(), NEWER);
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
            version: release.version(),
            installer,
            pending_files: files_in(&self.pending_folder),
        });
        if self.install_fails {
            Err(UpdaterError("the installer did not start".into()))
        } else {
            Ok(())
        }
    }
}

/// The Device updates of a fake connection.
struct Devices {
    app: watch::Sender<AppUpdateProgress>,
    os: watch::Sender<OsUpdateProgress>,
}

impl Devices {
    fn new() -> Self {
        Self {
            app: watch::Sender::new(AppUpdateProgress::Idle),
            os: watch::Sender::new(OsUpdateProgress::Idle),
        }
    }

    fn updates(&self) -> DeviceUpdates {
        DeviceUpdates {
            app: self.app.subscribe(),
            os: self.os.subscribe(),
        }
    }
}

/// The service with a fake, started for `RUNNING` in `folder`.
async fn started(
    folder: &Folder,
    checks: bool,
    install_fails: bool,
) -> (SelfUpdate, Script, Devices) {
    let (fake, script) = fake(folder, install_fails);
    let devices = Devices::new();
    let update = start(fake, folder.store(), RUNNING, checks, devices.updates()).await;
    (update, script, devices)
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

fn failed(step: FailedStep, message: &str) -> SelfUpdateState {
    SelfUpdateState::Failed {
        step,
        message: message.into(),
    }
}

/// `NEWER` as the pending update of `folder`, and, when `attempted`, as the
/// install an earlier run launched.
async fn pending(folder: &Folder, attempted: bool) {
    let store = folder.store();
    if attempted {
        store
            .store(release(NEWER), b"failed".to_vec())
            .await
            .unwrap();
        store.take().await.unwrap();
    }
    store
        .store(release(NEWER), b"installer".to_vec())
        .await
        .unwrap();
}

/// A started service with checks on that has downloaded `NEWER`.
async fn with_a_ready_update(
    folder: &Folder,
    install_fails: bool,
) -> (SelfUpdate, Script, Devices) {
    let (update, script, devices) = started(folder, true, install_fails).await;
    script.check(Ok(Some(release(NEWER))));
    script.done(Ok(b"installer".to_vec()));
    until(&update, ready(true)).await;
    (update, script, devices)
}

#[tokio::test]
async fn a_start_with_checks_on_checks() {
    let folder = Folder::new("start-on");
    let (update, script, _devices) = started(&folder, true, false).await;
    assert_eq!(state(&update), SelfUpdateState::Checking);
    script.check(Ok(None));
    until(&update, SelfUpdateState::UpToDate).await;
    assert_eq!(script.checked(), 1);
}

/// "Check now" is offered while it would check, and not while a check runs.
#[tokio::test]
async fn check_now_is_offered_only_while_nothing_is_under_way() {
    let folder = Folder::new("can-check");
    let (update, script, _devices) = started(&folder, true, false).await;
    assert!(!update.view().borrow().can_check_now);
    script.check(Ok(None));
    until(&update, SelfUpdateState::UpToDate).await;
    let view = update.view().borrow().clone();
    assert!(view.can_check_now);
    assert_eq!(view.line, "TinyThing is up to date.");
}

#[tokio::test]
async fn a_start_with_checks_off_checks_nothing() {
    let folder = Folder::new("start-off");
    let (update, script, _devices) = started(&folder, false, false).await;
    settle().await;
    assert_eq!(state(&update), SelfUpdateState::Idle);
    assert_eq!(script.checked(), 0);
}

#[tokio::test]
async fn a_newer_release_downloads_in_the_background_and_waits_as_the_pending_update() {
    let folder = Folder::new("download");
    let (update, script, _devices) = started(&folder, true, false).await;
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
    let folder = Folder::new("check-failed");
    let (update, script, _devices) = started(&folder, true, false).await;
    script.check(Err(UpdaterError("offline".into())));
    until(
        &update,
        failed(FailedStep::Check, "Could not check for updates."),
    )
    .await;
}

#[tokio::test]
async fn a_failed_download_fails_and_keeps_nothing() {
    let folder = Folder::new("download-failed");
    let (update, script, _devices) = started(&folder, true, false).await;
    script.check(Ok(Some(release(NEWER))));
    script.done(Err(UpdaterError("bad signature".into())));
    until(
        &update,
        failed(FailedStep::Download, "Could not download 0.3.0."),
    )
    .await;
    assert!(folder.files().is_empty());
}

#[tokio::test]
async fn check_now_checks_with_checks_off() {
    let folder = Folder::new("check-now");
    let (update, script, _devices) = started(&folder, false, false).await;
    update.check_now().unwrap();
    until(&update, SelfUpdateState::Checking).await;
    script.check(Ok(None));
    until(&update, SelfUpdateState::UpToDate).await;
    assert_eq!(script.checked(), 1);
}

#[tokio::test(start_paused = true)]
async fn it_checks_again_every_24_hours() {
    let folder = Folder::new("ticks");
    let (update, script, _devices) = started(&folder, true, false).await;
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
async fn a_pending_update_installs_at_start_after_it_is_consumed_and_attempted() {
    let folder = Folder::new("at-start");
    pending(&folder, false).await;
    let (update, script, _devices) = started(&folder, true, false).await;
    // Before `start` returned, so before the shell showed anything.
    assert_eq!(
        script.installs(),
        [Installed {
            version: NEWER,
            installer: b"installer".to_vec(),
            pending_files: vec![ATTEMPT_FILE.to_owned()],
        }]
    );
    assert_eq!(state(&update), installing());
    settle().await;
    assert_eq!(script.checked(), 0);
}

#[tokio::test]
async fn a_pending_update_installs_at_start_with_checks_off() {
    let folder = Folder::new("at-start-off");
    pending(&folder, false).await;
    let (_update, script, _devices) = started(&folder, false, false).await;
    assert_eq!(script.installs().len(), 1);
}

#[tokio::test]
async fn an_installer_that_cannot_be_launched_at_start_fails_and_leaves_nothing_pending() {
    let folder = Folder::new("at-start-failed");
    pending(&folder, false).await;
    let (update, script, _devices) = started(&folder, true, true).await;
    assert_eq!(script.installs().len(), 1);
    assert_eq!(
        state(&update),
        failed(FailedStep::Install, "The update to 0.3.0 did not install.")
    );
    assert_eq!(folder.files(), [ATTEMPT_FILE]);
    update.install_now().unwrap();
    settle().await;
    assert_eq!(script.installs(), []);
}

#[tokio::test]
async fn a_start_after_a_failed_install_shows_it_and_checks_nothing() {
    // The installer was launched, the process ended, and the old version
    // runs again.
    let folder = Folder::new("attempt-failed");
    folder
        .store()
        .store(release(NEWER), b"installer".to_vec())
        .await
        .unwrap();
    folder.store().take().await.unwrap();
    let (update, script, _devices) = started(&folder, true, false).await;
    assert_eq!(
        state(&update),
        failed(FailedStep::Install, "The update to 0.3.0 did not install.")
    );
    settle().await;
    assert_eq!(script.checked(), 0);
    // "Check now" tries again.
    update.check_now().unwrap();
    until(&update, SelfUpdateState::Checking).await;
}

#[tokio::test]
async fn a_version_whose_install_failed_never_installs_at_start_again() {
    // The start after the failure downloaded it again.
    let folder = Folder::new("attempt-again");
    pending(&folder, true).await;
    let (update, script, _devices) = started(&folder, true, false).await;
    assert_eq!(script.installs(), []);
    assert_eq!(state(&update), ready(true));
    // A click still installs it.
    update.install_now().unwrap();
    until(&update, installing()).await;
    assert_eq!(script.installs().len(), 1);
}

#[tokio::test]
async fn an_attempt_the_running_version_has_reached_is_forgotten() {
    let folder = Folder::new("attempt-done");
    folder
        .store()
        .store(release(RUNNING), b"installer".to_vec())
        .await
        .unwrap();
    folder.store().take().await.unwrap();
    assert_eq!(folder.files(), [ATTEMPT_FILE]);
    let (update, _script, _devices) = started(&folder, true, false).await;
    assert_eq!(state(&update), SelfUpdateState::Checking);
    assert!(folder.files().is_empty());
}

#[tokio::test]
async fn a_pending_update_that_is_not_newer_is_deleted_at_start() {
    let folder = Folder::new("not-newer");
    folder
        .store()
        .store(release(RUNNING), b"installer".to_vec())
        .await
        .unwrap();
    let (update, script, _devices) = started(&folder, true, false).await;
    assert!(folder.files().is_empty());
    assert_eq!(state(&update), SelfUpdateState::Checking);
    assert_eq!(script.installs(), []);
}

#[tokio::test]
async fn install_now_consumes_the_update_and_records_the_attempt_first_and_ignores_more_clicks() {
    let folder = Folder::new("install-now");
    let (update, script, _devices) = with_a_ready_update(&folder, false).await;
    update.install_now().unwrap();
    update.install_now().unwrap();
    until(&update, installing()).await;
    settle().await;
    assert_eq!(
        script.installs(),
        [Installed {
            version: NEWER,
            installer: b"installer".to_vec(),
            pending_files: vec![ATTEMPT_FILE.to_owned()],
        }]
    );
}

#[tokio::test]
async fn an_installer_that_cannot_be_launched_fails_and_leaves_nothing_pending() {
    let folder = Folder::new("install-failed");
    let (update, script, _devices) = with_a_ready_update(&folder, true).await;
    update.install_now().unwrap();
    until(
        &update,
        failed(FailedStep::Install, "The update to 0.3.0 did not install."),
    )
    .await;
    assert_eq!(script.installs().len(), 1);
    assert_eq!(folder.files(), [ATTEMPT_FILE]);
    // The next "Check now" downloads afresh.
    update.check_now().unwrap();
    until(&update, SelfUpdateState::Checking).await;
}

#[tokio::test]
async fn an_update_that_cannot_be_consumed_is_not_installed() {
    let folder = Folder::new("install-held");
    let (update, script, _devices) = with_a_ready_update(&folder, false).await;
    let held = folder.hold_sidecar();
    update.install_now().unwrap();
    until(
        &update,
        failed(FailedStep::Install, "Could not use the downloaded update."),
    )
    .await;
    assert_eq!(script.installs(), []);
    drop(held);
}

#[tokio::test]
async fn ready_shows_whether_install_now_would_install_while_a_device_update_runs() {
    let folder = Folder::new("sending");
    let (update, script, devices) = with_a_ready_update(&folder, false).await;
    devices.app.send_replace(AppUpdateProgress::Sending {
        version: NEWER,
        percent: Percent::new(10).unwrap(),
    });
    until(&update, ready(false)).await;
    update.install_now().unwrap();
    settle().await;
    assert_eq!(script.installs(), []);
    devices
        .app
        .send_replace(AppUpdateProgress::Done { version: NEWER });
    until(&update, ready(true)).await;
    devices
        .os
        .send_replace(OsUpdateProgress::Installing { version: NEWER });
    until(&update, ready(false)).await;
    devices
        .os
        .send_replace(OsUpdateProgress::Checking { version: NEWER });
    until(&update, ready(true)).await;
    update.install_now().unwrap();
    until(&update, installing()).await;
    assert_eq!(script.installs().len(), 1);
}

/// The service with a fake, started for `RUNNING` with checks on in
/// `folder`, that has downloaded `NEWER`; its loop does not run, so only
/// what a call reads itself counts.
async fn a_ready_service(folder: &Folder, devices: &Devices) -> (Service<Fake>, Script) {
    let (fake, script) = fake(folder, false);
    let (mut service, _jobs) =
        Service::start(fake, folder.store(), RUNNING, true, devices.updates()).await;
    service.job(Job::Checked(Ok(Some(release(NEWER))))).await;
    service
        .job(Job::Downloaded {
            id: 0,
            result: Ok(b"installer".to_vec()),
        })
        .await;
    assert_eq!(service.view().borrow().state, ready(true));
    (service, script)
}

#[tokio::test]
async fn nothing_installs_while_a_device_update_is_sending() {
    let folder = Folder::new("sending-click");
    let devices = Devices::new();
    let (mut service, script) = a_ready_service(&folder, &devices).await;
    let sending = [
        (
            AppUpdateProgress::Sending {
                version: NEWER,
                percent: Percent::new(10).unwrap(),
            },
            OsUpdateProgress::Idle,
        ),
        // An OS update needs the Tray app until the Device has restarted.
        (
            AppUpdateProgress::Idle,
            OsUpdateProgress::Sending {
                version: NEWER,
                percent: Percent::new(10).unwrap(),
            },
        ),
        (
            AppUpdateProgress::Idle,
            OsUpdateProgress::Installing { version: NEWER },
        ),
        (
            AppUpdateProgress::Idle,
            OsUpdateProgress::Restarting { version: NEWER },
        ),
    ];
    for (app, os) in sending {
        // Clicked right after the Device update started: nothing told the
        // service before the click.
        devices.app.send_replace(app);
        devices.os.send_replace(os);
        service.input(Input::InstallNow).await;
        assert_eq!(script.installs(), [], "{app:?} {os:?}");
        assert_eq!(service.view().borrow().state, ready(false));
    }
    devices
        .os
        .send_replace(OsUpdateProgress::Checking { version: NEWER });
    service.input(Input::InstallNow).await;
    assert_eq!(service.view().borrow().state, installing());
    assert_eq!(script.installs().len(), 1);
}

#[tokio::test]
async fn turning_checks_off_discards_the_pending_update() {
    let folder = Folder::new("off-ready");
    let (update, _script, _devices) = with_a_ready_update(&folder, false).await;
    update.checks_toggled(false).unwrap();
    until(&update, SelfUpdateState::Idle).await;
    assert!(folder.files().is_empty());
}

#[tokio::test]
async fn a_cancelled_download_cannot_become_the_pending_update() {
    let folder = Folder::new("off-downloading");
    let (fake, _script) = fake(&folder, false);
    let devices = Devices::new();
    let (mut service, _jobs) =
        Service::start(fake, folder.store(), RUNNING, true, devices.updates()).await;
    let state = |service: &Service<Fake>| service.view().borrow().state.clone();
    service.job(Job::Checked(Ok(Some(release(NEWER))))).await;
    assert_eq!(state(&service), downloading(0));
    // Download 0 is cancelled; download 1 starts.
    service.input(Input::ChecksToggled(false)).await;
    assert_eq!(state(&service), SelfUpdateState::Idle);
    service.input(Input::ChecksToggled(true)).await;
    service.job(Job::Checked(Ok(Some(release(NEWER))))).await;
    assert_eq!(state(&service), downloading(0));

    // What download 0 would still report is ignored.
    service
        .job(Job::Progress {
            id: 0,
            percent: Percent::new(50).unwrap(),
        })
        .await;
    service
        .job(Job::Downloaded {
            id: 0,
            result: Ok(b"cancelled".to_vec()),
        })
        .await;
    assert_eq!(state(&service), downloading(0));
    assert!(folder.files().is_empty());

    service
        .job(Job::Downloaded {
            id: 1,
            result: Ok(b"installer".to_vec()),
        })
        .await;
    assert_eq!(state(&service), ready(true));
    assert_eq!(
        folder.store().take().await.unwrap(),
        Some((release(NEWER), b"installer".to_vec()))
    );
}

#[tokio::test]
async fn turning_checks_on_checks() {
    let folder = Folder::new("on");
    let (update, script, _devices) = started(&folder, false, false).await;
    update.checks_toggled(true).unwrap();
    until(&update, SelfUpdateState::Checking).await;
    script.check(Ok(None));
    until(&update, SelfUpdateState::UpToDate).await;
}

#[tokio::test]
async fn a_build_without_updates_says_so_and_refuses_the_commands() {
    let update = SelfUpdate::unavailable(RUNNING);
    assert_eq!(state(&update), SelfUpdateState::Unavailable);
    assert_eq!(update.check_now(), Err(Refused::Unavailable));
    assert_eq!(update.install_now(), Err(Refused::Unavailable));
    assert_eq!(update.checks_toggled(false), Err(Refused::Unavailable));
    assert_eq!(state(&update), SelfUpdateState::Unavailable);
}

#[test]
fn a_stopped_service_refuses_the_commands() {
    let (inputs, received) = mpsc::unbounded_channel();
    drop(received);
    let update = SelfUpdate {
        inputs: Some(inputs),
        view: SelfUpdate::unavailable(RUNNING).view(),
    };
    assert_eq!(update.check_now(), Err(Refused::Stopped));
    assert_eq!(update.install_now(), Err(Refused::Stopped));
    assert_eq!(update.checks_toggled(true), Err(Refused::Stopped));
}

#[test]
fn the_view_serializes_as_the_settings_window_reads_it() {
    let view = SelfUpdateView::new("0.2.0".into(), ready(true), false);
    assert_eq!(
        serde_json::to_value(&view).unwrap(),
        serde_json::json!({
            "running": "0.2.0",
            "state": { "kind": "ready", "version": "0.3.0", "canInstall": true },
            "line": "0.3.0 is ready.",
            "link": null,
            "canCheckNow": false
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
    assert_eq!(
        serde_json::to_value(failed(FailedStep::Install, "Nope.")).unwrap(),
        serde_json::json!({ "kind": "failed", "step": "install", "message": "Nope." })
    );
}

#[tokio::test]
async fn the_view_streams_now_and_on_every_change_until_sending_fails() {
    let view = watch::Sender::new(SelfUpdateView::new(
        "0.2.0".into(),
        SelfUpdateState::Idle,
        true,
    ));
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

#[test]
fn a_release_takes_its_version_from_the_manifest() {
    for stated in ["0.3.0", "v0.3.0"] {
        let release = Release::from_manifest(serde_json::json!({ "version": stated })).unwrap();
        assert_eq!(release.version(), NEWER, "{stated}");
    }
    let named = Release::from_manifest(serde_json::json!({ "name": "0.3.0" })).unwrap();
    assert_eq!(named.version(), NEWER);
    for manifest in [
        serde_json::json!({}),
        serde_json::json!({ "version": 3 }),
        serde_json::json!({ "version": "0.3" }),
    ] {
        assert!(
            Release::from_manifest(manifest.clone()).is_err(),
            "{manifest}"
        );
    }
}
