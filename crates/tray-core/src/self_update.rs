//! The Tray app's own updates: when it checks GitHub Releases for a newer
//! version, when it downloads one and when it installs one.
//!
//! [`Policy`] is a pure state machine. The Tray shell (the updater plugin)
//! does the work and tells the policy what happened as an [`Event`]; the
//! policy answers with the [`Decision`]s to carry out. It holds no clock: the
//! shell raises [`Event::Tick`] every [`CHECK_INTERVAL`].
//!
//! The shell makes the policy with [`Policy::start`] when the Tray app
//! starts, passing what an earlier run left ([`Startup`]): the version of an
//! update it downloaded and did not install (the pending update) and the
//! version whose installer it launched (the attempt). It carries out the
//! decisions that come back before it handles any event.
//!
//! The rules (ticket 16):
//!
//! - It checks when the Tray app starts and on every tick, while checks are
//!   on. "Check now" works with checks off too.
//! - A newer version is downloaded in the background. Nothing installs by
//!   itself, only on a click ([`Event::InstallClicked`]) or at the next start
//!   of the Tray app (a downloaded update still pending, whether checks are
//!   on or off: a "Check now" with checks off may have downloaded it).
//! - Turning checks off cancels a running download, discards a ready update
//!   and drops a check in flight.
//! - At start, a pending update that is not newer than the running version
//!   is deleted ([`Decision::DiscardPending`]).
//! - [`Decision::InstallNow`] and [`Decision::InstallAtStart`] consume the
//!   pending update: before it launches the installer the shell deletes the
//!   pending file and its version sidecar and records the attempt. If the
//!   shell notices that the installer could not be launched, it tells the
//!   policy with [`Event::InstallFailed`], which ends in [`State::Failed`]
//!   (the next tick or "check now" downloads afresh).
//! - An installer that was launched and failed after the process ended
//!   (antivirus, a full disk, a locked file) shows at the next start: the
//!   attempted version is newer than the running one. That start is
//!   [`State::Failed`] with [`FailedStep::Install`] and checks nothing (a
//!   check would download the same release again); the next tick or "check
//!   now" does. The attempted version never installs at a start again, only
//!   on a click, so a failing installer cannot run at every other start. An
//!   attempt the running version has reached is forgotten
//!   ([`Decision::ForgetAttempt`]).
//! - From an install decision until the process ends the policy is
//!   [`State::Installing`]: further clicks install nothing, and nothing is
//!   checked, downloaded or discarded.
//! - Nothing installs while a Device update is being sent (the Tray app
//!   quitting would cut it off): [`Event::DeviceUpdateSending`] tells the
//!   policy, and [`Startup::sending`] at start (a pending update then waits
//!   for a click).

use protocol::{Percent, SoftwareVersion};
use std::time::Duration;

/// How often the shell raises [`Event::Tick`].
pub const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// Where the Tray app's own update stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Nothing asked yet, or checks are off and nothing was asked of them.
    Idle,
    /// Asking GitHub Releases for a newer version.
    Checking,
    /// The last check found no newer version.
    UpToDate,
    /// Downloading a newer version.
    Downloading {
        version: SoftwareVersion,
        progress: Percent,
    },
    /// A newer version is downloaded and waits for a click or the next
    /// start.
    Ready(SoftwareVersion),
    /// The installer of this version is being launched; the Tray app ends
    /// and the installer restarts it.
    Installing(SoftwareVersion),
    /// The last check, download or install failed; the next tick or "check
    /// now" tries again.
    Failed(FailedStep),
}

/// What failed, in [`State::Failed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailedStep {
    Check,
    Download,
    /// The installer could not be launched, or (seen at the next start) it
    /// was launched and did not install.
    Install,
}

/// What the shell tells the policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// [`CHECK_INTERVAL`] has passed.
    Tick,
    /// The user asked to check now.
    CheckNow,
    /// The user turned checks on (`true`) or off (`false`).
    ChecksToggled(bool),
    /// A check ended.
    CheckResult(CheckOutcome),
    /// The download got as far as this.
    DownloadProgress(Percent),
    /// The download finished and the update is stored.
    DownloadDone,
    /// The download failed.
    DownloadFailed,
    /// The user clicked "install".
    InstallClicked,
    /// The installer could not be launched after [`Decision::InstallNow`] or
    /// [`Decision::InstallAtStart`]. Ignored when no install was under way.
    InstallFailed,
    /// A Device update (an App update or an OS update) is being sent to the
    /// Device (`true`) or no longer is (`false`).
    DeviceUpdateSending(bool),
}

/// How a check ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckOutcome {
    /// GitHub Releases has this version.
    Newer(SoftwareVersion),
    /// It has nothing newer than the running version.
    UpToDate,
    /// The check could not be made (no network, GitHub down, bad metadata).
    Error,
}

/// What the shell must do. A policy answer is a list of them in order; an
/// empty list means do nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Ask GitHub Releases for a newer version.
    Check,
    /// Download this version in the background.
    Download(SoftwareVersion),
    /// Stop the download and delete what it wrote.
    CancelDownload,
    /// Delete the downloaded update.
    DiscardPending,
    /// Delete the record of an attempted install: the running version has
    /// reached it.
    ForgetAttempt,
    /// Install the downloaded update now (the Tray app restarts). This
    /// consumes the pending update: the shell deletes the pending file and
    /// its version sidecar and records the attempt before it launches the
    /// installer.
    InstallNow,
    /// Install the update an earlier run downloaded, now that the Tray app
    /// has started (the Tray app restarts). Consumes the pending update like
    /// [`InstallNow`](Self::InstallNow).
    InstallAtStart,
}

/// What [`Policy::start`] is told about the start of the Tray app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Startup {
    /// The version of the Tray app that runs.
    pub running: SoftwareVersion,
    /// Whether update checks are on (the setting).
    pub checks: bool,
    /// The version of an update an earlier run downloaded and did not
    /// install.
    pub pending: Option<SoftwareVersion>,
    /// The version whose installer an earlier run launched.
    pub attempted: Option<SoftwareVersion>,
    /// Whether a Device update is being sent.
    pub sending: bool,
}

/// The policy for the Tray app's own updates; see the module's rules.
#[derive(Debug)]
pub struct Policy {
    running: SoftwareVersion,
    checks: bool,
    sending: bool,
    state: State,
}

impl Policy {
    /// The policy of a Tray app that has just started, and the decisions to
    /// carry out first.
    pub fn start(startup: Startup) -> (Self, Vec<Decision>) {
        let Startup {
            running,
            checks,
            pending,
            attempted,
            sending,
        } = startup;
        let mut policy = Self {
            running,
            checks,
            sending,
            state: State::Idle,
        };
        let mut decisions = Vec::new();
        // Launched, yet the old version runs: the installer failed.
        let failed = attempted.filter(|attempted| *attempted > running);
        if attempted.is_some() && failed.is_none() {
            decisions.push(Decision::ForgetAttempt);
        }
        policy.state = match pending {
            // Not newer: it was installed or is outdated.
            Some(version) if version <= running => {
                decisions.push(Decision::DiscardPending);
                State::Idle
            }
            Some(version) if sending || failed.is_some_and(|failed| version <= failed) => {
                State::Ready(version)
            }
            Some(version) => {
                decisions.push(Decision::InstallAtStart);
                State::Installing(version)
            }
            None => State::Idle,
        };
        if policy.state == State::Idle {
            if failed.is_some() {
                policy.state = State::Failed(FailedStep::Install);
            } else if checks {
                policy.state = State::Checking;
                decisions.push(Decision::Check);
            }
        }
        (policy, decisions)
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// Whether a click on "install" would install now.
    pub fn can_install(&self) -> bool {
        matches!(self.state, State::Ready(_)) && !self.sending
    }

    /// Whether "check now" would start a check: not while a check, a
    /// download or an install is under way or an update waits.
    pub fn can_check_now(&self) -> bool {
        match self.state {
            State::Idle | State::UpToDate | State::Failed(_) => true,
            State::Checking
            | State::Downloading { .. }
            | State::Ready(_)
            | State::Installing(_) => false,
        }
    }

    /// Takes in what happened and says what to do about it.
    pub fn handle(&mut self, event: Event) -> Vec<Decision> {
        match event {
            Event::Tick if self.checks => self.check_unless_busy(),
            Event::Tick => Vec::new(),
            Event::CheckNow => self.check_unless_busy(),
            Event::ChecksToggled(checks) => self.toggled(checks),
            Event::CheckResult(outcome) => self.checked(outcome),
            Event::DownloadProgress(progress) => {
                if let State::Downloading { version, .. } = self.state {
                    self.state = State::Downloading { version, progress };
                }
                Vec::new()
            }
            Event::DownloadDone => {
                if let State::Downloading { version, .. } = self.state {
                    self.state = State::Ready(version);
                }
                Vec::new()
            }
            Event::DownloadFailed => {
                if matches!(self.state, State::Downloading { .. }) {
                    self.state = State::Failed(FailedStep::Download);
                }
                Vec::new()
            }
            Event::InstallClicked => match self.state {
                State::Ready(version) if self.can_install() => {
                    self.state = State::Installing(version);
                    vec![Decision::InstallNow]
                }
                _ => Vec::new(),
            },
            Event::InstallFailed if matches!(self.state, State::Installing(_)) => {
                self.state = State::Failed(FailedStep::Install);
                vec![Decision::DiscardPending]
            }
            Event::InstallFailed => Vec::new(),
            Event::DeviceUpdateSending(sending) => {
                self.sending = sending;
                Vec::new()
            }
        }
    }

    /// Starts a check unless one runs, a download runs, an update waits or
    /// installs.
    fn check_unless_busy(&mut self) -> Vec<Decision> {
        if !self.can_check_now() {
            return Vec::new();
        }
        self.state = State::Checking;
        vec![Decision::Check]
    }

    fn toggled(&mut self, checks: bool) -> Vec<Decision> {
        if checks == self.checks {
            return Vec::new();
        }
        self.checks = checks;
        if checks {
            return self.check_unless_busy();
        }
        let decisions = match self.state {
            // The installer has the update: nothing is left to discard.
            State::Installing(_) => return Vec::new(),
            State::Downloading { .. } => vec![Decision::CancelDownload],
            State::Ready(_) => vec![Decision::DiscardPending],
            State::Idle | State::Checking | State::UpToDate | State::Failed(_) => Vec::new(),
        };
        // A check in flight is dropped too: its result will find the state
        // not waiting for one.
        self.state = State::Idle;
        decisions
    }

    /// Takes the result of a check, if one is awaited.
    fn checked(&mut self, outcome: CheckOutcome) -> Vec<Decision> {
        if self.state != State::Checking {
            return Vec::new();
        }
        match outcome {
            CheckOutcome::Newer(version) if version > self.running => {
                self.state = State::Downloading {
                    version,
                    progress: Percent::MIN,
                };
                return vec![Decision::Download(version)];
            }
            CheckOutcome::Newer(_) | CheckOutcome::UpToDate => self.state = State::UpToDate,
            CheckOutcome::Error => self.state = State::Failed(FailedStep::Check),
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use CheckOutcome::{Error, Newer, UpToDate as NoNewer};
    use Decision::{
        CancelDownload, Check, DiscardPending, Download, ForgetAttempt, InstallAtStart, InstallNow,
    };

    const RUNNING: SoftwareVersion = SoftwareVersion::new(0, 2, 0);
    const NEWER: SoftwareVersion = SoftwareVersion::new(0, 3, 0);
    const OLDER: SoftwareVersion = SoftwareVersion::new(0, 1, 0);

    fn percent(value: u8) -> Percent {
        Percent::new(value).unwrap()
    }

    /// The start of a Tray app `RUNNING` with checks on or off, `pending`,
    /// no install attempted and no Device update being sent.
    fn start(checks: bool, pending: Option<SoftwareVersion>) -> (Policy, Vec<Decision>) {
        Policy::start(Startup {
            running: RUNNING,
            checks,
            pending,
            attempted: None,
            sending: false,
        })
    }

    /// The start of a Tray app `RUNNING` with checks on, `pending` and the
    /// install of `attempted` launched by an earlier run.
    fn start_after_attempt(
        pending: Option<SoftwareVersion>,
        attempted: SoftwareVersion,
    ) -> (Policy, Vec<Decision>) {
        Policy::start(Startup {
            running: RUNNING,
            checks: true,
            pending,
            attempted: Some(attempted),
            sending: false,
        })
    }

    /// A started policy with checks on or off and nothing pending.
    fn started(checks: bool) -> Policy {
        start(checks, None).0
    }

    /// A policy that has found `NEWER` and is downloading it.
    fn downloading() -> Policy {
        let mut policy = started(true);
        policy.handle(Event::CheckResult(Newer(NEWER)));
        policy
    }

    /// A policy with `NEWER` downloaded.
    fn ready() -> Policy {
        let mut policy = downloading();
        policy.handle(Event::DownloadDone);
        policy
    }

    /// A started policy in each state that is not busy (waiting for a click
    /// or for a tick).
    fn resting() -> Vec<(Policy, State)> {
        let up_to_date = {
            let mut policy = started(true);
            policy.handle(Event::CheckResult(NoNewer));
            policy
        };
        let failed = {
            let mut policy = started(true);
            policy.handle(Event::CheckResult(Error));
            policy
        };
        vec![
            (started(false), State::Idle),
            (up_to_date, State::UpToDate),
            (failed, State::Failed(FailedStep::Check)),
        ]
    }

    #[test]
    fn a_start_with_checks_on_checks() {
        let (policy, decisions) = start(true, None);
        assert_eq!(decisions, [Check]);
        assert_eq!(policy.state(), State::Checking);
    }

    #[test]
    fn a_start_with_checks_off_does_nothing() {
        let (policy, decisions) = start(false, None);
        assert_eq!(decisions, []);
        assert_eq!(policy.state(), State::Idle);
    }

    #[test]
    fn a_tick_with_checks_on_checks_from_every_resting_state() {
        for (mut policy, state) in resting() {
            if state == State::Idle {
                continue;
            }
            assert_eq!(policy.handle(Event::Tick), [Check], "{state:?}");
            assert_eq!(policy.state(), State::Checking, "{state:?}");
        }
    }

    #[test]
    fn a_tick_with_checks_off_does_nothing() {
        for (mut policy, state) in resting() {
            if state != State::Idle {
                policy.handle(Event::ChecksToggled(false));
            }
            let before = policy.state();
            assert_eq!(policy.handle(Event::Tick), [], "{state:?}");
            assert_eq!(policy.state(), before, "{state:?}");
        }
    }

    #[test]
    fn a_tick_does_not_start_a_second_check_or_disturb_a_download_or_a_pending_update() {
        let mut checking = started(true);
        assert_eq!(checking.handle(Event::Tick), []);
        assert_eq!(checking.state(), State::Checking);

        let mut downloading = downloading();
        assert_eq!(downloading.handle(Event::Tick), []);
        assert_eq!(
            downloading.state(),
            State::Downloading {
                version: NEWER,
                progress: percent(0)
            }
        );

        let mut ready = ready();
        assert_eq!(ready.handle(Event::Tick), []);
        assert_eq!(ready.state(), State::Ready(NEWER));
    }

    #[test]
    fn check_now_works_with_checks_off() {
        let mut policy = started(false);
        assert_eq!(policy.handle(Event::CheckNow), [Check]);
        assert_eq!(policy.state(), State::Checking);
    }

    #[test]
    fn check_now_works_from_every_resting_state() {
        for (mut policy, state) in resting() {
            assert_eq!(policy.handle(Event::CheckNow), [Check], "{state:?}");
            assert_eq!(policy.state(), State::Checking, "{state:?}");
        }
    }

    #[test]
    fn check_now_does_nothing_while_busy_or_with_an_update_ready() {
        let mut checking = started(true);
        assert_eq!(checking.handle(Event::CheckNow), []);
        let mut downloading = downloading();
        assert_eq!(downloading.handle(Event::CheckNow), []);
        let mut ready = ready();
        assert_eq!(ready.handle(Event::CheckNow), []);
        assert_eq!(ready.state(), State::Ready(NEWER));
    }

    #[test]
    fn a_newer_version_is_downloaded() {
        let mut policy = started(true);
        assert_eq!(
            policy.handle(Event::CheckResult(Newer(NEWER))),
            [Download(NEWER)]
        );
        assert_eq!(
            policy.state(),
            State::Downloading {
                version: NEWER,
                progress: percent(0)
            }
        );
    }

    #[test]
    fn a_version_that_is_not_newer_is_not_downloaded() {
        for version in [RUNNING, OLDER] {
            let mut policy = started(true);
            assert_eq!(policy.handle(Event::CheckResult(Newer(version))), []);
            assert_eq!(policy.state(), State::UpToDate, "{version:?}");
        }
    }

    #[test]
    fn no_newer_version_is_up_to_date() {
        let mut policy = started(true);
        assert_eq!(policy.handle(Event::CheckResult(NoNewer)), []);
        assert_eq!(policy.state(), State::UpToDate);
    }

    #[test]
    fn a_failed_check_fails() {
        let mut policy = started(true);
        assert_eq!(policy.handle(Event::CheckResult(Error)), []);
        assert_eq!(policy.state(), State::Failed(FailedStep::Check));
    }

    #[test]
    fn a_check_result_nobody_waits_for_is_ignored() {
        let mut policy = ready();
        assert_eq!(
            policy.handle(Event::CheckResult(Newer(SoftwareVersion::new(9, 0, 0)))),
            []
        );
        assert_eq!(policy.state(), State::Ready(NEWER));
        let mut policy = started(false);
        assert_eq!(policy.handle(Event::CheckResult(Newer(NEWER))), []);
        assert_eq!(policy.state(), State::Idle);
    }

    #[test]
    fn a_check_now_that_finds_a_newer_version_downloads_it_with_checks_off() {
        let mut policy = started(false);
        policy.handle(Event::CheckNow);
        assert_eq!(
            policy.handle(Event::CheckResult(Newer(NEWER))),
            [Download(NEWER)]
        );
        assert_eq!(policy.handle(Event::DownloadDone), []);
        assert_eq!(policy.state(), State::Ready(NEWER));
    }

    #[test]
    fn progress_moves_the_download() {
        let mut policy = downloading();
        assert_eq!(policy.handle(Event::DownloadProgress(percent(40))), []);
        assert_eq!(
            policy.state(),
            State::Downloading {
                version: NEWER,
                progress: percent(40)
            }
        );
        assert_eq!(policy.handle(Event::DownloadProgress(percent(100))), []);
        assert_eq!(
            policy.state(),
            State::Downloading {
                version: NEWER,
                progress: percent(100)
            }
        );
    }

    #[test]
    fn progress_outside_a_download_is_ignored() {
        let mut policy = started(false);
        policy.handle(Event::DownloadProgress(percent(40)));
        assert_eq!(policy.state(), State::Idle);
        let mut policy = ready();
        policy.handle(Event::DownloadProgress(percent(40)));
        assert_eq!(policy.state(), State::Ready(NEWER));
    }

    #[test]
    fn a_finished_download_waits_for_a_click_and_installs_nothing() {
        let mut policy = downloading();
        policy.handle(Event::DownloadProgress(percent(100)));
        assert_eq!(policy.handle(Event::DownloadDone), []);
        assert_eq!(policy.state(), State::Ready(NEWER));
        assert!(policy.can_install());
    }

    #[test]
    fn a_failed_download_fails() {
        let mut policy = downloading();
        assert_eq!(policy.handle(Event::DownloadFailed), []);
        assert_eq!(policy.state(), State::Failed(FailedStep::Download));
    }

    #[test]
    fn a_download_that_ends_without_a_download_is_ignored() {
        let mut policy = started(false);
        assert_eq!(policy.handle(Event::DownloadDone), []);
        assert_eq!(policy.handle(Event::DownloadFailed), []);
        assert_eq!(policy.state(), State::Idle);
    }

    #[test]
    fn a_click_installs_a_ready_update() {
        let mut policy = ready();
        assert_eq!(policy.handle(Event::InstallClicked), [InstallNow]);
        assert_eq!(policy.state(), State::Installing(NEWER));
    }

    /// A policy that is installing `NEWER` after a click.
    fn installing() -> Policy {
        let mut policy = ready();
        policy.handle(Event::InstallClicked);
        policy
    }

    /// What the settings window offers matches what a click does.
    #[test]
    fn check_now_is_offered_exactly_when_it_would_check() {
        for (policy, state) in resting() {
            assert!(policy.can_check_now(), "{state:?}");
        }
        for policy in [started(true), downloading(), ready(), installing()] {
            assert!(!policy.can_check_now(), "{:?}", policy.state());
        }
    }

    #[test]
    fn while_installing_further_clicks_are_ignored() {
        let mut policy = installing();
        assert!(!policy.can_install());
        assert_eq!(policy.handle(Event::InstallClicked), []);
        assert_eq!(policy.state(), State::Installing(NEWER));
        let (mut at_start, _) = start(true, Some(NEWER));
        assert_eq!(at_start.handle(Event::InstallClicked), []);
    }

    #[test]
    fn while_installing_nothing_checks_downloads_or_discards() {
        let mut policy = installing();
        assert_eq!(policy.handle(Event::Tick), []);
        assert_eq!(policy.handle(Event::CheckNow), []);
        assert_eq!(policy.handle(Event::CheckResult(Newer(NEWER))), []);
        assert_eq!(policy.handle(Event::DownloadDone), []);
        // The installer has the update already: turning checks off has
        // nothing left to discard.
        assert_eq!(policy.handle(Event::ChecksToggled(false)), []);
        assert_eq!(policy.handle(Event::ChecksToggled(true)), []);
        policy.handle(Event::DeviceUpdateSending(true));
        policy.handle(Event::DeviceUpdateSending(false));
        assert_eq!(policy.state(), State::Installing(NEWER));
        assert!(!policy.can_install());
    }

    #[test]
    fn a_click_with_nothing_ready_installs_nothing() {
        let mut busy = vec![started(true), downloading()];
        busy.extend(resting().into_iter().map(|(policy, _)| policy));
        for mut policy in busy {
            let before = policy.state();
            assert_eq!(policy.handle(Event::InstallClicked), [], "{before:?}");
            assert_eq!(policy.state(), before);
            assert!(!policy.can_install());
        }
    }

    #[test]
    fn nothing_installs_while_a_device_update_is_sending() {
        let mut policy = ready();
        policy.handle(Event::DeviceUpdateSending(true));
        assert!(!policy.can_install());
        assert_eq!(policy.handle(Event::InstallClicked), []);
        assert_eq!(policy.state(), State::Ready(NEWER));
    }

    #[test]
    fn a_click_installs_again_once_the_device_update_is_done() {
        let mut policy = ready();
        policy.handle(Event::DeviceUpdateSending(true));
        policy.handle(Event::InstallClicked);
        policy.handle(Event::DeviceUpdateSending(false));
        assert!(policy.can_install());
        // The click that was refused is not remembered: nothing installs
        // but on a click.
        assert_eq!(policy.state(), State::Ready(NEWER));
        assert_eq!(policy.handle(Event::InstallClicked), [InstallNow]);
    }

    #[test]
    fn a_device_update_sending_does_not_stop_checking_or_downloading() {
        let mut policy = started(true);
        policy.handle(Event::DeviceUpdateSending(true));
        assert_eq!(
            policy.handle(Event::CheckResult(Newer(NEWER))),
            [Download(NEWER)]
        );
        assert_eq!(policy.handle(Event::DownloadDone), []);
        assert_eq!(policy.handle(Event::Tick), []);
        assert_eq!(policy.state(), State::Ready(NEWER));
    }

    #[test]
    fn turning_checks_off_cancels_a_download() {
        let mut policy = downloading();
        policy.handle(Event::DownloadProgress(percent(50)));
        assert_eq!(policy.handle(Event::ChecksToggled(false)), [CancelDownload]);
        assert_eq!(policy.state(), State::Idle);
    }

    #[test]
    fn a_cancelled_download_cannot_become_a_ready_update() {
        let mut policy = downloading();
        policy.handle(Event::ChecksToggled(false));
        assert_eq!(policy.handle(Event::DownloadProgress(percent(60))), []);
        assert_eq!(policy.handle(Event::DownloadDone), []);
        assert_eq!(policy.handle(Event::DownloadFailed), []);
        assert_eq!(policy.state(), State::Idle);
    }

    #[test]
    fn turning_checks_off_discards_a_pending_update() {
        let mut policy = ready();
        assert_eq!(policy.handle(Event::ChecksToggled(false)), [DiscardPending]);
        assert_eq!(policy.state(), State::Idle);
        assert_eq!(policy.handle(Event::InstallClicked), []);
    }

    #[test]
    fn turning_checks_off_drops_a_check_in_flight() {
        let mut policy = started(true);
        assert_eq!(policy.handle(Event::ChecksToggled(false)), []);
        assert_eq!(policy.state(), State::Idle);
        assert_eq!(policy.handle(Event::CheckResult(Newer(NEWER))), []);
        assert_eq!(policy.state(), State::Idle);
    }

    #[test]
    fn turning_checks_off_with_nothing_going_on_decides_nothing() {
        for (mut policy, state) in resting() {
            let decisions = policy.handle(Event::ChecksToggled(false));
            assert!(decisions.is_empty(), "{state:?}: {decisions:?}");
            assert_eq!(policy.state(), State::Idle, "{state:?}");
        }
    }

    #[test]
    fn turning_checks_on_checks() {
        let mut policy = started(false);
        assert_eq!(policy.handle(Event::ChecksToggled(true)), [Check]);
        assert_eq!(policy.state(), State::Checking);
        // Then every tick does too.
        policy.handle(Event::CheckResult(NoNewer));
        assert_eq!(policy.handle(Event::Tick), [Check]);
    }

    #[test]
    fn turning_checks_on_again_changes_nothing() {
        let mut policy = ready();
        assert_eq!(policy.handle(Event::ChecksToggled(true)), []);
        assert_eq!(policy.state(), State::Ready(NEWER));
        let mut policy = started(true);
        assert_eq!(policy.handle(Event::ChecksToggled(true)), []);
        assert_eq!(policy.state(), State::Checking);
    }

    #[test]
    fn a_pending_newer_update_installs_at_the_start() {
        let (policy, decisions) = start(true, Some(NEWER));
        assert_eq!(decisions, [InstallAtStart]);
        assert_eq!(policy.state(), State::Installing(NEWER));
        assert!(!policy.can_install());
    }

    #[test]
    fn a_pending_update_that_is_not_newer_is_deleted_at_the_start() {
        for pending in [RUNNING, OLDER] {
            // Then the start goes on as one without a pending update.
            let (policy, decisions) = start(true, Some(pending));
            assert_eq!(decisions, [DiscardPending, Check], "{pending:?}");
            assert_eq!(policy.state(), State::Checking);

            let (off, decisions) = start(false, Some(pending));
            assert_eq!(decisions, [DiscardPending], "{pending:?}");
            assert_eq!(off.state(), State::Idle);
        }
    }

    #[test]
    fn a_pending_update_with_checks_off_installs_at_the_start() {
        // A "Check now" with checks off downloaded it; the user did not click.
        let (policy, decisions) = start(false, Some(NEWER));
        assert_eq!(decisions, [InstallAtStart]);
        assert_eq!(policy.state(), State::Installing(NEWER));
    }

    #[test]
    fn a_pending_update_waits_for_a_click_when_a_device_update_is_sending_at_the_start() {
        let (mut policy, decisions) = Policy::start(Startup {
            running: RUNNING,
            checks: true,
            pending: Some(NEWER),
            attempted: None,
            sending: true,
        });
        assert_eq!(decisions, []);
        assert_eq!(policy.state(), State::Ready(NEWER));
        assert!(!policy.can_install());
        policy.handle(Event::DeviceUpdateSending(false));
        assert_eq!(policy.handle(Event::InstallClicked), [InstallNow]);
    }

    #[test]
    fn an_attempted_install_newer_than_the_running_version_failed() {
        // The installer was launched and the process ended, but the version
        // that runs now is the old one.
        let (mut policy, decisions) = start_after_attempt(None, NEWER);
        // Shown, and nothing is checked at the start: a check would download
        // the release whose installer has just failed.
        assert_eq!(decisions, []);
        assert_eq!(policy.state(), State::Failed(FailedStep::Install));
        assert_eq!(policy.handle(Event::Tick), [Check]);
    }

    #[test]
    fn after_a_failed_attempt_with_checks_off_check_now_still_checks() {
        let (mut policy, decisions) = Policy::start(Startup {
            running: RUNNING,
            checks: false,
            pending: None,
            attempted: Some(NEWER),
            sending: false,
        });
        assert_eq!(decisions, []);
        assert_eq!(policy.state(), State::Failed(FailedStep::Install));
        assert_eq!(policy.handle(Event::Tick), []);
        assert_eq!(policy.handle(Event::CheckNow), [Check]);
    }

    #[test]
    fn a_version_whose_install_failed_never_installs_at_the_start_again() {
        // An earlier run downloaded it again after the failure.
        let (mut policy, decisions) = start_after_attempt(Some(NEWER), NEWER);
        assert_eq!(decisions, []);
        assert_eq!(policy.state(), State::Ready(NEWER));
        // Only a click installs it.
        assert!(policy.can_install());
        assert_eq!(policy.handle(Event::InstallClicked), [InstallNow]);
    }

    #[test]
    fn a_pending_update_newer_than_the_failed_attempt_installs_at_the_start() {
        let newest = SoftwareVersion::new(0, 4, 0);
        let (policy, decisions) = start_after_attempt(Some(newest), NEWER);
        assert_eq!(decisions, [InstallAtStart]);
        assert_eq!(policy.state(), State::Installing(newest));
    }

    #[test]
    fn an_attempt_the_running_version_has_reached_is_forgotten() {
        for attempted in [RUNNING, OLDER] {
            let (policy, decisions) = start_after_attempt(None, attempted);
            assert_eq!(decisions, [ForgetAttempt, Check], "{attempted:?}");
            assert_eq!(policy.state(), State::Checking);

            let (policy, decisions) = start_after_attempt(Some(NEWER), attempted);
            assert_eq!(decisions, [ForgetAttempt, InstallAtStart], "{attempted:?}");
            assert_eq!(policy.state(), State::Installing(NEWER));
        }
    }

    #[test]
    fn a_failed_install_discards_the_update_and_fails() {
        let mut policy = ready();
        assert_eq!(policy.handle(Event::InstallClicked), [InstallNow]);
        assert_eq!(policy.handle(Event::InstallFailed), [DiscardPending]);
        assert_eq!(policy.state(), State::Failed(FailedStep::Install));
        assert!(!policy.can_install());
        assert_eq!(policy.handle(Event::InstallClicked), []);
    }

    #[test]
    fn a_failed_install_at_the_start_discards_the_update_and_fails() {
        let (mut policy, _) = start(true, Some(NEWER));
        assert_eq!(policy.handle(Event::InstallFailed), [DiscardPending]);
        assert_eq!(policy.state(), State::Failed(FailedStep::Install));
    }

    #[test]
    fn after_a_failed_install_the_next_tick_or_check_now_checks_again() {
        let mut ticked = installing();
        ticked.handle(Event::InstallFailed);
        assert_eq!(ticked.handle(Event::Tick), [Check]);
        assert_eq!(ticked.state(), State::Checking);

        let mut asked = installing();
        asked.handle(Event::InstallFailed);
        assert_eq!(asked.handle(Event::CheckNow), [Check]);
    }

    #[test]
    fn an_install_failure_nobody_waits_for_is_ignored() {
        // A ready update that nobody clicked is not being installed either.
        let mut others = vec![started(true), started(false), downloading(), ready()];
        others.extend(resting().into_iter().map(|(policy, _)| policy));
        for mut policy in others {
            let before = policy.state();
            assert_eq!(policy.handle(Event::InstallFailed), [], "{before:?}");
            assert_eq!(policy.state(), before);
        }
    }
}
