//! The Tray app's own updates: when it checks GitHub Releases for a newer
//! version, when it downloads one and when it installs one.
//!
//! [`Policy`] is a pure state machine. The Tray shell (the updater plugin)
//! does the work and tells the policy what happened as an [`Event`]; the
//! policy answers with the [`Decision`]s to carry out. It holds no clock: the
//! shell raises [`Event::Tick`] every [`CHECK_INTERVAL`].
//!
//! The rules (ticket 16):
//!
//! - It checks when the Tray app starts and on every tick, while checks are
//!   on. "Check now" works with checks off too.
//! - A newer version is downloaded in the background. Nothing installs by
//!   itself, only on a click ([`Event::InstallClicked`]) or at the next start
//!   of the Tray app (a downloaded update still pending, [`Event::Started`]).
//! - Turning checks off cancels a running download, discards a pending
//!   update and drops a check in flight.
//! - At start, a pending update that is not newer than the running version
//!   is deleted ([`Decision::DiscardPending`]).
//! - Nothing installs while a Device update is being sent (the Tray app
//!   quitting would cut it off): [`Event::DeviceUpdateSending`] tells the
//!   policy.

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
    Downloading(Percent),
    /// A newer version is downloaded and waits for a click or the next
    /// start.
    Ready(SoftwareVersion),
    /// The last check or download failed; the next tick or "check now"
    /// tries again.
    Failed,
}

/// What the shell tells the policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The Tray app started. `pending` is the version of an update that an
    /// earlier run downloaded and did not install, if there is one.
    Started { pending: Option<SoftwareVersion> },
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
    /// A Device app update is being sent to the Device (`true`) or no longer
    /// is (`false`).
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
    /// Install the downloaded update now (the Tray app restarts).
    InstallNow,
    /// Install the update an earlier run downloaded, now that the Tray app
    /// has started (the Tray app restarts).
    InstallAtStart,
}

/// The policy for the Tray app's own updates; see the module's rules.
#[derive(Debug)]
pub struct Policy {
    running: SoftwareVersion,
    checks: bool,
    sending: bool,
    state: State,
    /// The version being downloaded.
    incoming: Option<SoftwareVersion>,
}

impl Policy {
    /// A policy for the Tray app `running`, with checks on or off as the
    /// setting says. It waits for [`Event::Started`].
    pub fn new(running: SoftwareVersion, checks: bool) -> Self {
        Self {
            running,
            checks,
            sending: false,
            state: State::Idle,
            incoming: None,
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// Whether a click on "install" would install now.
    pub fn can_install(&self) -> bool {
        matches!(self.state, State::Ready(_)) && !self.sending
    }

    /// Takes in what happened and says what to do about it.
    pub fn handle(&mut self, event: Event) -> Vec<Decision> {
        match event {
            Event::Started { pending } => self.started(pending),
            Event::Tick if self.checks => self.check_unless_busy(),
            Event::Tick => Vec::new(),
            Event::CheckNow => self.check_unless_busy(),
            Event::ChecksToggled(checks) => self.toggled(checks),
            Event::CheckResult(outcome) => self.checked(outcome),
            Event::DownloadProgress(percent) => {
                if matches!(self.state, State::Downloading(_)) {
                    self.state = State::Downloading(percent);
                }
                Vec::new()
            }
            Event::DownloadDone => {
                if let (State::Downloading(_), Some(version)) = (self.state, self.incoming.take()) {
                    self.state = State::Ready(version);
                }
                Vec::new()
            }
            Event::DownloadFailed => {
                if matches!(self.state, State::Downloading(_)) {
                    self.incoming = None;
                    self.state = State::Failed;
                }
                Vec::new()
            }
            Event::InstallClicked if self.can_install() => vec![Decision::InstallNow],
            Event::InstallClicked => Vec::new(),
            Event::DeviceUpdateSending(sending) => {
                self.sending = sending;
                Vec::new()
            }
        }
    }

    fn started(&mut self, pending: Option<SoftwareVersion>) -> Vec<Decision> {
        let mut decisions = Vec::new();
        match pending {
            Some(version) if self.checks && version > self.running => {
                self.state = State::Ready(version);
                return vec![Decision::InstallAtStart];
            }
            // Not newer, or the user does not want updates: delete it.
            Some(_) => decisions.push(Decision::DiscardPending),
            None => {}
        }
        if self.checks {
            self.state = State::Checking;
            decisions.push(Decision::Check);
        } else {
            self.state = State::Idle;
        }
        decisions
    }

    /// Starts a check unless one runs, a download runs or an update waits.
    fn check_unless_busy(&mut self) -> Vec<Decision> {
        match self.state {
            State::Idle | State::UpToDate | State::Failed => {
                self.state = State::Checking;
                vec![Decision::Check]
            }
            State::Checking | State::Downloading(_) | State::Ready(_) => Vec::new(),
        }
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
            State::Downloading(_) => vec![Decision::CancelDownload],
            State::Ready(_) => vec![Decision::DiscardPending],
            State::Idle | State::Checking | State::UpToDate | State::Failed => Vec::new(),
        };
        // A check in flight is dropped too: its result will find the state
        // not waiting for one.
        self.incoming = None;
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
                self.incoming = Some(version);
                self.state = State::Downloading(Percent::MIN);
                return vec![Decision::Download(version)];
            }
            CheckOutcome::Newer(_) | CheckOutcome::UpToDate => self.state = State::UpToDate,
            CheckOutcome::Error => self.state = State::Failed,
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use CheckOutcome::{Error, Newer, UpToDate as NoNewer};
    use Decision::{CancelDownload, Check, DiscardPending, Download, InstallAtStart, InstallNow};

    const RUNNING: SoftwareVersion = SoftwareVersion::new(0, 2, 0);
    const NEWER: SoftwareVersion = SoftwareVersion::new(0, 3, 0);
    const OLDER: SoftwareVersion = SoftwareVersion::new(0, 1, 0);

    fn percent(value: u8) -> Percent {
        Percent::new(value).unwrap()
    }

    /// A started policy with checks on or off and nothing pending.
    fn started(checks: bool) -> Policy {
        let mut policy = Policy::new(RUNNING, checks);
        policy.handle(Event::Started { pending: None });
        policy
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
            (failed, State::Failed),
        ]
    }

    #[test]
    fn it_checks_every_24_hours() {
        assert_eq!(CHECK_INTERVAL, Duration::from_secs(86_400));
    }

    #[test]
    fn a_start_with_checks_on_checks() {
        let mut policy = Policy::new(RUNNING, true);
        assert_eq!(policy.handle(Event::Started { pending: None }), [Check]);
        assert_eq!(policy.state(), State::Checking);
    }

    #[test]
    fn a_start_with_checks_off_does_nothing() {
        let mut policy = Policy::new(RUNNING, false);
        assert_eq!(policy.handle(Event::Started { pending: None }), []);
        assert_eq!(policy.state(), State::Idle);
    }

    #[test]
    fn a_tick_with_checks_on_checks_from_every_resting_state() {
        let mut idle = Policy::new(RUNNING, true);
        // Never started: nothing was asked yet.
        assert_eq!(idle.handle(Event::Tick), [Check]);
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
        assert_eq!(downloading.state(), State::Downloading(percent(0)));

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
        assert_eq!(policy.state(), State::Downloading(percent(0)));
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
        assert_eq!(policy.state(), State::Failed);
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
        assert_eq!(policy.state(), State::Downloading(percent(40)));
        assert_eq!(policy.handle(Event::DownloadProgress(percent(100))), []);
        assert_eq!(policy.state(), State::Downloading(percent(100)));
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
        assert_eq!(policy.state(), State::Failed);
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
        let mut policy = Policy::new(RUNNING, true);
        assert_eq!(
            policy.handle(Event::Started {
                pending: Some(NEWER)
            }),
            [InstallAtStart]
        );
        assert_eq!(policy.state(), State::Ready(NEWER));
    }

    #[test]
    fn a_pending_update_that_is_not_newer_is_deleted_at_the_start() {
        for pending in [RUNNING, OLDER] {
            let mut policy = Policy::new(RUNNING, true);
            // Then the start goes on as one without a pending update.
            assert_eq!(
                policy.handle(Event::Started {
                    pending: Some(pending)
                }),
                [DiscardPending, Check],
                "{pending:?}"
            );
            assert_eq!(policy.state(), State::Checking);

            let mut off = Policy::new(RUNNING, false);
            assert_eq!(
                off.handle(Event::Started {
                    pending: Some(pending)
                }),
                [DiscardPending],
                "{pending:?}"
            );
            assert_eq!(off.state(), State::Idle);
        }
    }

    #[test]
    fn a_pending_update_with_checks_off_is_deleted_at_the_start() {
        let mut policy = Policy::new(RUNNING, false);
        assert_eq!(
            policy.handle(Event::Started {
                pending: Some(NEWER)
            }),
            [DiscardPending]
        );
        assert_eq!(policy.state(), State::Idle);
    }

    #[test]
    fn a_pending_update_at_the_start_does_not_wait_for_a_click_or_a_check() {
        let mut policy = Policy::new(RUNNING, true);
        let decisions = policy.handle(Event::Started {
            pending: Some(NEWER),
        });
        assert!(!decisions.contains(&Check));
    }
}
