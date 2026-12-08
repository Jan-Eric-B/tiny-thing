//! The trial of a new Device app after an App update: the rule that decides,
//! from what happens on the local socket and the time, whether it is healthy
//! and kept, or rolled back. Pure, so the rule is tested without sockets.
//!
//! The rule (ticket 13, with ticket 20's watchdog values): the new Device app
//! must connect on the local socket, report the version its package states
//! and say it has drawn its first frame (`Drawn`) within [`TRIAL_DEADLINE`],
//! then hold that link for [`HEALTHY_HOLD`]. A link of the new Device app
//! (one that reported the right version) that ends before that is a crash.
//!
//! What the rule does not count against a Device app, so a good one is not
//! rolled back for it:
//!
//! - Links opened before the restart that began the trial (the Device app
//!   being replaced). A link opened during the restart counts: the new
//!   Device app may connect before the Device daemon is done noting it.
//! - A link that reports another version: that is not the new Device app (the
//!   old one reconnecting just before it is stopped, say); it is ignored, and
//!   only names the reason if the deadline passes.
//! - A link that ends before it reported its version.
//!
//! So a Device app that reports the right version and keeps its link fails
//! only by not sending `Drawn` within [`TRIAL_DEADLINE`].
//!
//! The same rule, for a Device app of any version ([`Trial::any_version`]),
//! is the Device app's half of an OS update's Confirm
//! ([`os_update`](crate::os_update)): there the Device app that runs after the
//! reboot is whichever one the new TinyThing OS starts.

use crate::app_update::health::{LinkEvent, LinkId};
use protocol::{RollbackReason, SoftwareVersion};
use std::time::Duration;
use tokio::time::Instant;

/// How long the new Device app must hold its link after it has drawn.
/// Longer than ticket 20's `WatchdogSec=10s` plus `RestartSec=1`, so a Device
/// app that hangs after its first frame is killed, and its link ends, inside
/// it.
pub const HEALTHY_HOLD: Duration = Duration::from_secs(30);

/// How long the new Device app has, from the start of its trial, to connect,
/// report its version and draw. Covers a start that fails after ticket 20's
/// `TimeoutStartSec=15s` and is tried again, with room to spare.
pub const TRIAL_DEADLINE: Duration = Duration::from_secs(60);

/// What happened that the trial looks at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrialEvent {
    /// Something on the local socket.
    Link(LinkEvent),
    /// Only the time has moved on.
    Timer,
}

/// What a trial has come to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Not decided yet; ask again by this moment at the latest.
    WaitUntil(Instant),
    /// The new Device app is healthy: keep it.
    Healthy,
    /// The new Device app failed: roll it back.
    Unhealthy(RollbackReason),
}

/// One trial of a new Device app ([module docs](self)).
#[derive(Debug, Clone)]
pub struct Trial {
    /// The version the Device app must report; `None`: any.
    expected: Option<SoftwareVersion>,
    /// The first link that counts: the links before it belong to the Device
    /// app being replaced.
    first: LinkId,
    deadline: Instant,
    watched: Option<Watched>,
    saw_wrong_version: bool,
    saw_link_end: bool,
}

/// The newest link opened since the trial began.
#[derive(Debug, Clone)]
struct Watched {
    id: LinkId,
    /// It reported the expected version.
    matched: bool,
    /// When it said it has drawn, after reporting the expected version.
    drawn_at: Option<Instant>,
}

impl Trial {
    /// A trial of a Device app that must report `expected`, starting `now`,
    /// of the links from `first` on: take it before asking for the restart
    /// ([`AppHealth::next_link`](super::health::AppHealth::next_link)), so a
    /// new Device app that links before the restart returns counts.
    #[must_use]
    pub fn start(expected: SoftwareVersion, first: LinkId, now: Instant) -> Self {
        Self::new(Some(expected), first, now)
    }

    /// A trial of a Device app of any version, starting `now`: the first
    /// link since then that reports a version is the one watched.
    #[must_use]
    pub fn any_version(now: Instant) -> Self {
        Self::new(None, LinkId(0), now)
    }

    fn new(expected: Option<SoftwareVersion>, first: LinkId, now: Instant) -> Self {
        Self {
            expected,
            first,
            deadline: now + TRIAL_DEADLINE,
            watched: None,
            saw_wrong_version: false,
            saw_link_end: false,
        }
    }

    /// Takes in `event`, which happened `now`, and says where the trial
    /// stands. Once it says [`Decision::Healthy`] or
    /// [`Decision::Unhealthy`], the trial is over.
    pub fn on(&mut self, event: TrialEvent, now: Instant) -> Decision {
        if let TrialEvent::Link(event) = event
            && event.link() >= self.first
            && let Some(failed) = self.take(event, now)
        {
            return failed;
        }
        match self.watched.as_ref().and_then(|watched| watched.drawn_at) {
            Some(drawn_at) if now >= drawn_at + HEALTHY_HOLD => Decision::Healthy,
            Some(drawn_at) => Decision::WaitUntil(drawn_at + HEALTHY_HOLD),
            None if now >= self.deadline => Decision::Unhealthy(self.missed_deadline()),
            None => Decision::WaitUntil(self.deadline),
        }
    }

    /// Notes `event`; a decision only when it ends the trial at once.
    fn take(&mut self, event: LinkEvent, now: Instant) -> Option<Decision> {
        match event {
            LinkEvent::Opened(id) => {
                // A new link replaces the one before (the newest connection
                // wins): for the new Device app's link that is its end.
                if self.watched.as_ref().is_some_and(|watched| watched.matched) {
                    return Some(Decision::Unhealthy(RollbackReason::Crashed));
                }
                self.watched = Some(Watched {
                    id,
                    matched: false,
                    drawn_at: None,
                });
            }
            LinkEvent::Version(id, version) => {
                let expected = self.expected;
                let watched = self.watched_mut(id)?;
                if expected.is_none_or(|expected| expected == version) {
                    watched.matched = true;
                } else {
                    // Not the new Device app: forget the link.
                    self.watched = None;
                    self.saw_wrong_version = true;
                }
            }
            LinkEvent::Drawn(id) => {
                if let Some(watched) = self.watched_mut(id)
                    && watched.matched
                    && watched.drawn_at.is_none()
                {
                    watched.drawn_at = Some(now);
                }
            }
            LinkEvent::Ended(id) => {
                let watched = self.watched_mut(id)?;
                if watched.matched {
                    return Some(Decision::Unhealthy(RollbackReason::Crashed));
                }
                self.watched = None;
                self.saw_link_end = true;
            }
        }
        None
    }

    fn watched_mut(&mut self, id: LinkId) -> Option<&mut Watched> {
        self.watched.as_mut().filter(|watched| watched.id == id)
    }

    /// Why a Device app that never became healthy failed.
    fn missed_deadline(&self) -> RollbackReason {
        if self.saw_wrong_version {
            RollbackReason::WrongVersion
        } else if self.saw_link_end {
            RollbackReason::Crashed
        } else {
            RollbackReason::NeverHealthy
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEW: SoftwareVersion = SoftwareVersion::new(0, 3, 0);
    const OLD: SoftwareVersion = SoftwareVersion::new(0, 2, 0);

    fn seconds(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    /// A trial started at `t0`, fed `events` at their offsets from it.
    struct Run {
        trial: Trial,
        t0: Instant,
    }

    impl Run {
        fn new() -> Self {
            let t0 = Instant::now();
            Self {
                trial: Trial::start(NEW, LinkId(1), t0),
                t0,
            }
        }

        fn at(&mut self, offset: Duration, event: LinkEvent) -> Decision {
            self.trial.on(TrialEvent::Link(event), self.t0 + offset)
        }

        fn timer(&mut self, offset: Duration) -> Decision {
            self.trial.on(TrialEvent::Timer, self.t0 + offset)
        }

        /// Link 1 connects at 1 s, reports `version`, draws at 2 s.
        fn starts(&mut self, version: SoftwareVersion) {
            self.at(seconds(1), LinkEvent::Opened(LinkId(1)));
            self.at(seconds(1), LinkEvent::Version(LinkId(1), version));
            self.at(seconds(2), LinkEvent::Drawn(LinkId(1)));
        }
    }

    #[test]
    fn a_device_app_that_draws_and_holds_its_link_for_30_seconds_is_healthy() {
        let mut run = Run::new();
        run.starts(NEW);

        assert_eq!(
            run.timer(seconds(31)),
            Decision::WaitUntil(run.t0 + seconds(32))
        );
        assert_eq!(run.timer(seconds(32)), Decision::Healthy);
    }

    #[test]
    fn a_link_opened_before_the_first_that_counts_is_left_out() {
        let mut run = Run::new();
        run.at(seconds(0), LinkEvent::Opened(LinkId(0)));
        run.at(seconds(0), LinkEvent::Version(LinkId(0), NEW));
        run.at(seconds(1), LinkEvent::Drawn(LinkId(0)));

        assert_eq!(
            run.at(seconds(2), LinkEvent::Ended(LinkId(0))),
            Decision::WaitUntil(run.t0 + seconds(60))
        );
        assert_eq!(
            run.timer(seconds(60)),
            Decision::Unhealthy(RollbackReason::NeverHealthy)
        );
    }

    #[test]
    fn its_link_ending_within_the_30_seconds_is_a_crash() {
        let mut run = Run::new();
        run.starts(NEW);

        assert_eq!(
            run.at(seconds(20), LinkEvent::Ended(LinkId(1))),
            Decision::Unhealthy(RollbackReason::Crashed)
        );
    }

    #[test]
    fn its_link_ending_before_it_drew_is_a_crash_at_once() {
        let mut run = Run::new();
        run.at(seconds(1), LinkEvent::Opened(LinkId(1)));
        run.at(seconds(1), LinkEvent::Version(LinkId(1), NEW));

        assert_eq!(
            run.at(seconds(2), LinkEvent::Ended(LinkId(1))),
            Decision::Unhealthy(RollbackReason::Crashed)
        );
    }

    #[test]
    fn a_new_link_replacing_its_link_is_a_crash() {
        let mut run = Run::new();
        run.starts(NEW);

        assert_eq!(
            run.at(seconds(5), LinkEvent::Opened(LinkId(2))),
            Decision::Unhealthy(RollbackReason::Crashed)
        );
    }

    #[test]
    fn a_device_app_that_never_connects_fails_at_60_seconds() {
        let mut run = Run::new();

        assert_eq!(
            run.timer(seconds(59)),
            Decision::WaitUntil(run.t0 + seconds(60))
        );
        assert_eq!(
            run.timer(seconds(60)),
            Decision::Unhealthy(RollbackReason::NeverHealthy)
        );
    }

    #[test]
    fn a_device_app_that_never_draws_fails_at_60_seconds() {
        let mut run = Run::new();
        run.at(seconds(1), LinkEvent::Opened(LinkId(1)));
        run.at(seconds(1), LinkEvent::Version(LinkId(1), NEW));

        assert_eq!(
            run.timer(seconds(60)),
            Decision::Unhealthy(RollbackReason::NeverHealthy)
        );
    }

    #[test]
    fn drawing_just_before_the_deadline_still_gets_its_30_seconds() {
        let mut run = Run::new();
        run.at(seconds(1), LinkEvent::Opened(LinkId(1)));
        run.at(seconds(1), LinkEvent::Version(LinkId(1), NEW));
        run.at(seconds(59), LinkEvent::Drawn(LinkId(1)));

        assert_eq!(
            run.timer(seconds(60)),
            Decision::WaitUntil(run.t0 + seconds(89))
        );
        assert_eq!(run.timer(seconds(89)), Decision::Healthy);
    }

    #[test]
    fn a_link_of_another_version_is_ignored_and_a_later_right_one_passes() {
        let mut run = Run::new();
        run.starts(OLD);
        assert_eq!(
            run.at(seconds(3), LinkEvent::Ended(LinkId(1))),
            Decision::WaitUntil(run.t0 + seconds(60))
        );
        run.at(seconds(4), LinkEvent::Opened(LinkId(2)));
        run.at(seconds(4), LinkEvent::Version(LinkId(2), NEW));
        run.at(seconds(5), LinkEvent::Drawn(LinkId(2)));

        assert_eq!(run.timer(seconds(35)), Decision::Healthy);
    }

    #[test]
    fn only_another_version_by_the_deadline_is_a_wrong_version() {
        let mut run = Run::new();
        run.starts(OLD);

        assert_eq!(
            run.timer(seconds(60)),
            Decision::Unhealthy(RollbackReason::WrongVersion)
        );
    }

    #[test]
    fn drawn_counts_only_after_the_right_version() {
        let mut run = Run::new();
        run.at(seconds(1), LinkEvent::Opened(LinkId(1)));
        run.at(seconds(1), LinkEvent::Drawn(LinkId(1)));

        assert_eq!(
            run.timer(seconds(40)),
            Decision::WaitUntil(run.t0 + seconds(60))
        );
    }

    #[test]
    fn links_from_before_the_trial_do_not_count() {
        let mut run = Run::new();

        assert_eq!(
            run.at(seconds(1), LinkEvent::Ended(LinkId(7))),
            Decision::WaitUntil(run.t0 + seconds(60))
        );
        run.at(seconds(1), LinkEvent::Version(LinkId(7), NEW));
        run.at(seconds(1), LinkEvent::Drawn(LinkId(7)));
        assert_eq!(
            run.timer(seconds(40)),
            Decision::WaitUntil(run.t0 + seconds(60))
        );
    }

    #[test]
    fn a_trial_of_any_version_takes_the_first_link_that_reports_one() {
        let t0 = Instant::now();
        let mut trial = Trial::any_version(t0);
        let at = |offset| t0 + seconds(offset);
        trial.on(TrialEvent::Link(LinkEvent::Opened(LinkId(1))), at(1));
        trial.on(TrialEvent::Link(LinkEvent::Version(LinkId(1), OLD)), at(1));
        trial.on(TrialEvent::Link(LinkEvent::Drawn(LinkId(1))), at(2));

        assert_eq!(trial.on(TrialEvent::Timer, at(32)), Decision::Healthy);
    }

    #[test]
    fn a_trial_of_any_version_still_counts_its_link_ending_as_a_crash() {
        let t0 = Instant::now();
        let mut trial = Trial::any_version(t0);
        trial.on(TrialEvent::Link(LinkEvent::Opened(LinkId(1))), t0);
        trial.on(TrialEvent::Link(LinkEvent::Version(LinkId(1), NEW)), t0);

        assert_eq!(
            trial.on(
                TrialEvent::Link(LinkEvent::Ended(LinkId(1))),
                t0 + seconds(5)
            ),
            Decision::Unhealthy(RollbackReason::Crashed)
        );
    }

    #[test]
    fn a_link_that_ends_before_its_version_only_names_the_reason() {
        let mut run = Run::new();
        run.at(seconds(1), LinkEvent::Opened(LinkId(1)));

        assert_eq!(
            run.at(seconds(2), LinkEvent::Ended(LinkId(1))),
            Decision::WaitUntil(run.t0 + seconds(60))
        );
        assert_eq!(
            run.timer(seconds(60)),
            Decision::Unhealthy(RollbackReason::Crashed)
        );
    }
}
