//! When the Device daemon Confirms a Slot on trial: the Device app ran and
//! drew healthily, by the App trial rule ([`Trial`], for a Device app of any
//! version), AND the Device daemon bound its Tray port on the USB address. A
//! Tray app need not be reachable. Pure, like the App trial.
//!
//! The Device daemon binds its Tray port before it runs (`DeviceDaemon::bind`;
//! a port that cannot be bound ends it, and systemd starts it again), so the
//! rule only has the Device app left to judge.
//!
//! A Device app that fails the rule gives the Slot up at once.
//!
//! The Device app starts on its own at boot, often before the Device daemon
//! has decided the boot: the rule starts from the link it has already
//! opened ([`AppHealth::follow`](crate::app_update::AppHealth::follow)), as
//! if it had happened at the rule's start, and takes the events that queued
//! in the follower's receiver meanwhile as if they happened then too. When
//! the Device daemon restarted the Device app at its start, every link
//! opened before that restart belongs to the Device app it stopped, and the
//! rule leaves them out, however late their events arrive.

use crate::app_update::health::{CurrentLink, LinkId};
use crate::app_update::{Decision, LinkEvent, Trial, TrialEvent};
use protocol::RollbackReason;
use tokio::time::Instant;

/// What the Confirm rule has come to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Not decided yet; ask again by this moment at the latest.
    WaitUntil(Instant),
    /// Confirm the Slot.
    Confirm,
    /// The Device app failed (`reason`): give the Slot up.
    GiveUp(RollbackReason),
}

/// One Confirm of a Slot on trial ([module docs](self)).
#[derive(Debug, Clone)]
pub(crate) struct ConfirmRule {
    /// The Device app's trial; `None` once it passed.
    app: Option<Trial>,
    /// The first link that counts: the links before it belong to a Device
    /// app the Device daemon stopped at its start.
    first: LinkId,
}

impl ConfirmRule {
    /// The rule for a Slot that booted on trial, starting `now`, with the
    /// Device app's link open when the Device daemon started (`current`,
    /// from [`AppHealth::follow`](crate::app_update::AppHealth::follow),
    /// whose receiver then feeds [`on`](Self::on)): what it has reported so
    /// far counts as reported `now`, so its 30 seconds count from here.
    ///
    /// `restarted` is the first link that can be the Device app's, if the
    /// Device daemon restarted it at its start (dropping a `current` Device
    /// app made for another local protocol, resuming an App update): every
    /// link before it, `current` too, belongs to the Device app being
    /// stopped, and its end would count as a crash of the one on trial.
    pub(crate) fn start(
        now: Instant,
        current: Option<CurrentLink>,
        restarted: Option<LinkId>,
    ) -> Self {
        let first = restarted.unwrap_or(LinkId(0));
        let mut app = Trial::any_version(now);
        if let Some(link) = current.filter(|link| link.id >= first) {
            let mut seen = vec![LinkEvent::Opened(link.id)];
            seen.extend(
                link.version
                    .map(|version| LinkEvent::Version(link.id, version)),
            );
            if link.drawn {
                seen.push(LinkEvent::Drawn(link.id));
            }
            for event in seen {
                // Opening, reporting and drawing decide nothing on their own.
                let _ = app.on(TrialEvent::Link(event), now);
            }
        }
        Self {
            app: Some(app),
            first,
        }
    }

    /// Takes in `event` about the Device app (or only the time moving on),
    /// which happened `now`, and says where the Confirm stands. Once it says
    /// [`Verdict::Confirm`] or [`Verdict::GiveUp`], it is over.
    pub(crate) fn on(&mut self, event: TrialEvent, now: Instant) -> Verdict {
        let event = match event {
            TrialEvent::Link(event) if event.link() < self.first => TrialEvent::Timer,
            event => event,
        };
        let Some(trial) = self.app.as_mut() else {
            return Verdict::Confirm;
        };
        match trial.on(event, now) {
            Decision::WaitUntil(moment) => Verdict::WaitUntil(moment),
            Decision::Unhealthy(reason) => Verdict::GiveUp(reason),
            Decision::Healthy => {
                self.app = None;
                Verdict::Confirm
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_update::AppHealth;
    use crate::app_update::health::LinkId;
    use protocol::SoftwareVersion;
    use std::time::Duration;
    use tokio::sync::broadcast::error::TryRecvError;

    /// A Confirm started at `t0`, fed events at their offsets from it.
    struct Run {
        rule: ConfirmRule,
        t0: Instant,
    }

    impl Run {
        fn new() -> Self {
            Self::with(None, None)
        }

        fn with(current: Option<CurrentLink>, restarted: Option<LinkId>) -> Self {
            let t0 = Instant::now();
            Self {
                rule: ConfirmRule::start(t0, current, restarted),
                t0,
            }
        }

        fn at(&mut self, seconds: u64, event: TrialEvent) -> Verdict {
            self.rule.on(event, self.t0 + Duration::from_secs(seconds))
        }

        fn link(&mut self, seconds: u64, event: LinkEvent) -> Verdict {
            self.at(seconds, TrialEvent::Link(event))
        }

        fn timer(&mut self, seconds: u64) -> Verdict {
            self.at(seconds, TrialEvent::Timer)
        }

        /// A Device app of some version connects at 1 s and draws at 2 s.
        fn app_draws(&mut self) {
            self.link(1, LinkEvent::Opened(LinkId(1)));
            self.link(
                1,
                LinkEvent::Version(LinkId(1), SoftwareVersion::new(0, 9, 0)),
            );
            self.link(2, LinkEvent::Drawn(LinkId(1)));
        }
    }

    #[test]
    fn a_healthy_device_app_confirms() {
        let mut run = Run::new();
        run.app_draws();

        assert_eq!(
            run.timer(31),
            Verdict::WaitUntil(run.t0 + Duration::from_secs(32))
        );
        assert_eq!(run.timer(32), Verdict::Confirm);
    }

    #[test]
    fn a_device_app_is_not_confirmed_before_it_is_healthy() {
        let mut run = Run::new();
        run.app_draws();

        assert_eq!(
            run.timer(10),
            Verdict::WaitUntil(run.t0 + Duration::from_secs(32))
        );
    }

    #[test]
    fn a_device_app_that_crashes_gives_the_slot_up_at_once() {
        let mut run = Run::new();
        run.app_draws();

        assert_eq!(
            run.link(10, LinkEvent::Ended(LinkId(1))),
            Verdict::GiveUp(RollbackReason::Crashed)
        );
    }

    #[test]
    fn a_device_app_that_never_draws_gives_the_slot_up_at_60_seconds() {
        let mut run = Run::new();

        assert_eq!(run.timer(60), Verdict::GiveUp(RollbackReason::NeverHealthy));
    }

    const VERSION: SoftwareVersion = SoftwareVersion::new(0, 9, 0);

    fn link(version: Option<SoftwareVersion>, drawn: bool) -> CurrentLink {
        CurrentLink {
            id: LinkId(7),
            version,
            drawn,
        }
    }

    #[test]
    fn a_device_app_that_drew_before_the_start_confirms_30_seconds_after_it() {
        let mut run = Run::with(Some(link(Some(VERSION), true)), None);

        assert_eq!(
            run.timer(0),
            Verdict::WaitUntil(run.t0 + Duration::from_secs(30))
        );
        assert_eq!(run.timer(30), Verdict::Confirm);
    }

    #[test]
    fn a_device_app_linked_before_the_start_goes_on_from_where_it_got() {
        // Connected, not reported yet: it reports and draws after the start.
        let mut run = Run::with(Some(link(None, false)), None);
        run.link(3, LinkEvent::Version(LinkId(7), VERSION));
        run.link(4, LinkEvent::Drawn(LinkId(7)));
        assert_eq!(run.timer(34), Verdict::Confirm);

        // Reported, then its link ends: a crash.
        let mut run = Run::with(Some(link(Some(VERSION), true)), None);
        assert_eq!(
            run.link(5, LinkEvent::Ended(LinkId(7))),
            Verdict::GiveUp(RollbackReason::Crashed)
        );
    }

    #[test]
    fn links_older_than_a_restart_at_start_do_not_count_however_late_they_report() {
        // The Device daemon restarted the Device app at its start, before
        // link 10: the link open then (7), and one the stopped Device app
        // opened just before the restart (8), belong to the one being
        // stopped. Their events arrive after the rule started.
        let mut run = Run::with(Some(link(Some(VERSION), true)), Some(LinkId(10)));
        let sixty = Verdict::WaitUntil(run.t0 + Duration::from_secs(60));

        assert_eq!(run.link(1, LinkEvent::Ended(LinkId(7))), sixty);
        assert_eq!(run.link(1, LinkEvent::Opened(LinkId(8))), sixty);
        assert_eq!(run.link(1, LinkEvent::Version(LinkId(8), VERSION)), sixty);
        assert_eq!(run.link(1, LinkEvent::Drawn(LinkId(8))), sixty);
        assert_eq!(run.link(2, LinkEvent::Ended(LinkId(8))), sixty);
        run.link(3, LinkEvent::Opened(LinkId(10)));
        run.link(3, LinkEvent::Version(LinkId(10), VERSION));
        run.link(4, LinkEvent::Drawn(LinkId(10)));
        assert_eq!(
            run.timer(33),
            Verdict::WaitUntil(run.t0 + Duration::from_secs(34))
        );
        assert_eq!(run.timer(34), Verdict::Confirm);
    }

    #[test]
    fn without_a_restart_at_start_every_link_counts() {
        let mut run = Run::with(None, None);
        run.link(1, LinkEvent::Opened(LinkId(0)));
        run.link(1, LinkEvent::Version(LinkId(0), VERSION));

        assert_eq!(
            run.link(2, LinkEvent::Ended(LinkId(0))),
            Verdict::GiveUp(RollbackReason::Crashed)
        );
    }

    /// The seam: the Device app connects and draws before the Device daemon
    /// decides the boot; the rule follows the local socket's feed from then.
    #[test]
    fn a_device_app_that_connected_and_drew_before_the_boot_was_decided_confirms() {
        let health = AppHealth::default();
        let app = health.opened();
        app.publish(LinkEvent::Version(app.id(), VERSION));
        app.publish(LinkEvent::Drawn(app.id()));

        let (current, mut events) = health.follow();
        let t0 = Instant::now();
        let mut rule = ConfirmRule::start(t0, current, None);

        assert_eq!(events.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(
            rule.on(TrialEvent::Timer, t0 + Duration::from_secs(29)),
            Verdict::WaitUntil(t0 + Duration::from_secs(30))
        );
        assert_eq!(
            rule.on(TrialEvent::Timer, t0 + Duration::from_secs(30)),
            Verdict::Confirm
        );
    }

    #[test]
    fn a_device_app_linked_before_the_boot_was_decided_that_then_crashes_gives_up() {
        let health = AppHealth::default();
        let app = health.opened();
        app.publish(LinkEvent::Version(app.id(), VERSION));
        let (current, mut events) = health.follow();
        let t0 = Instant::now();
        let mut rule = ConfirmRule::start(t0, current, None);

        drop(app);

        let ended = events.try_recv().unwrap();
        assert_eq!(
            rule.on(TrialEvent::Link(ended), t0 + Duration::from_secs(2)),
            Verdict::GiveUp(RollbackReason::Crashed)
        );
    }
}
