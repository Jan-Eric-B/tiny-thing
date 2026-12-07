//! When the Device daemon Confirms a Slot on trial: the Device app ran and
//! drew healthily, by the App trial rule ([`Trial`], for a Device app of any
//! version), AND the Device daemon bound its Tray port on the USB address. A
//! Tray app need not be reachable. Pure, like the App trial.
//!
//! A Device app that fails the rule gives the Slot up at once. A port that is
//! never bound is waited for without end: the trial guard reboots the Device
//! after a while, and three boots without a Confirm fall back.
//!
//! The Device app starts on its own at boot, often before the Device daemon
//! has decided the boot: the rule starts from the link it has already
//! opened ([`AppHealth::follow`](crate::app_update::AppHealth::follow)), as
//! if it had happened at the rule's start.

use crate::app_update::health::CurrentLink;
use crate::app_update::{Decision, LinkEvent, Trial, TrialEvent};
use protocol::RollbackReason;
use tokio::time::Instant;

/// What happened that the Confirm rule looks at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConfirmEvent {
    /// For the Device app's half (also [`TrialEvent::Timer`]).
    App(TrialEvent),
    /// The Device daemon bound its Tray port.
    PortBound,
}

/// What the Confirm rule has come to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Not decided yet; ask again by this moment at the latest.
    WaitUntil(Instant),
    /// The Device app is healthy; the Tray port is not bound yet.
    WaitForPort,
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
    port_bound: bool,
}

impl ConfirmRule {
    /// The rule for a Slot that booted on trial, starting `now`, with the
    /// Tray port bound already or not, and the Device app's link open now
    /// (`current`, from [`AppHealth::follow`](crate::app_update::AppHealth::follow),
    /// whose receiver then feeds [`on`](Self::on)): what it has reported so
    /// far counts as reported `now`, so its 30 seconds count from here.
    ///
    /// Every restart of the Device app that the Device daemon asks for at
    /// its start (dropping a `current` Device app made for another local
    /// protocol, resuming an App update) must be asked for after `follow`
    /// and before this, and then `current` must be `None`: the link open then
    /// belongs to the Device app being stopped, and its end would count as a
    /// crash of the one on trial. The link the restarted Device app opens
    /// comes through the receiver.
    pub(crate) fn start(now: Instant, port_bound: bool, current: Option<CurrentLink>) -> Self {
        let mut app = Trial::any_version(now);
        if let Some(link) = current {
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
            port_bound,
        }
    }

    /// Takes in `event`, which happened `now`, and says where the Confirm
    /// stands. Once it says [`Verdict::Confirm`] or [`Verdict::GiveUp`], it
    /// is over.
    pub(crate) fn on(&mut self, event: ConfirmEvent, now: Instant) -> Verdict {
        let app_event = match event {
            ConfirmEvent::App(event) => event,
            ConfirmEvent::PortBound => {
                self.port_bound = true;
                TrialEvent::Timer
            }
        };
        if let Some(trial) = self.app.as_mut() {
            match trial.on(app_event, now) {
                Decision::WaitUntil(moment) => return Verdict::WaitUntil(moment),
                Decision::Unhealthy(reason) => return Verdict::GiveUp(reason),
                Decision::Healthy => self.app = None,
            }
        }
        if self.port_bound {
            Verdict::Confirm
        } else {
            Verdict::WaitForPort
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
            Self::with(false, None)
        }

        fn with(port_bound: bool, current: Option<CurrentLink>) -> Self {
            let t0 = Instant::now();
            Self {
                rule: ConfirmRule::start(t0, port_bound, current),
                t0,
            }
        }

        fn at(&mut self, seconds: u64, event: ConfirmEvent) -> Verdict {
            self.rule.on(event, self.t0 + Duration::from_secs(seconds))
        }

        fn link(&mut self, seconds: u64, event: LinkEvent) -> Verdict {
            self.at(seconds, ConfirmEvent::App(TrialEvent::Link(event)))
        }

        fn timer(&mut self, seconds: u64) -> Verdict {
            self.at(seconds, ConfirmEvent::App(TrialEvent::Timer))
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
    fn a_healthy_device_app_and_a_bound_port_confirm() {
        let mut run = Run::new();
        run.at(0, ConfirmEvent::PortBound);
        run.app_draws();

        assert_eq!(
            run.timer(31),
            Verdict::WaitUntil(run.t0 + Duration::from_secs(32))
        );
        assert_eq!(run.timer(32), Verdict::Confirm);
    }

    #[test]
    fn a_healthy_device_app_waits_for_the_port_and_confirms_once_it_is_bound() {
        let mut run = Run::new();
        run.app_draws();

        assert_eq!(run.timer(32), Verdict::WaitForPort);
        // The Device app's link ending now no longer counts.
        assert_eq!(
            run.link(100, LinkEvent::Ended(LinkId(1))),
            Verdict::WaitForPort
        );
        assert_eq!(run.at(300, ConfirmEvent::PortBound), Verdict::Confirm);
    }

    #[test]
    fn a_bound_port_does_not_confirm_before_the_device_app_is_healthy() {
        let mut run = Run::new();
        run.app_draws();

        assert_eq!(
            run.at(10, ConfirmEvent::PortBound),
            Verdict::WaitUntil(run.t0 + Duration::from_secs(32))
        );
    }

    #[test]
    fn a_device_app_that_crashes_gives_the_slot_up_at_once_even_with_the_port_bound() {
        let mut run = Run::new();
        run.at(0, ConfirmEvent::PortBound);
        run.app_draws();

        assert_eq!(
            run.link(10, LinkEvent::Ended(LinkId(1))),
            Verdict::GiveUp(RollbackReason::Crashed)
        );
    }

    #[test]
    fn a_device_app_that_never_draws_gives_the_slot_up_at_60_seconds() {
        let mut run = Run::new();
        run.at(0, ConfirmEvent::PortBound);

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
    fn a_port_bound_before_the_start_counts() {
        let mut run = Run::with(true, None);
        run.app_draws();

        assert_eq!(run.timer(32), Verdict::Confirm);
    }

    #[test]
    fn a_device_app_that_drew_before_the_start_confirms_30_seconds_after_it() {
        let mut run = Run::with(true, Some(link(Some(VERSION), true)));

        assert_eq!(
            run.timer(0),
            Verdict::WaitUntil(run.t0 + Duration::from_secs(30))
        );
        assert_eq!(run.timer(30), Verdict::Confirm);
    }

    #[test]
    fn a_device_app_linked_before_the_start_goes_on_from_where_it_got() {
        // Connected, not reported yet: it reports and draws after the start.
        let mut run = Run::with(true, Some(link(None, false)));
        run.link(3, LinkEvent::Version(LinkId(7), VERSION));
        run.link(4, LinkEvent::Drawn(LinkId(7)));
        assert_eq!(run.timer(34), Verdict::Confirm);

        // Reported, then its link ends: a crash.
        let mut run = Run::with(true, Some(link(Some(VERSION), true)));
        assert_eq!(
            run.link(5, LinkEvent::Ended(LinkId(7))),
            Verdict::GiveUp(RollbackReason::Crashed)
        );
    }

    #[test]
    fn without_the_link_open_at_the_start_its_end_does_not_count() {
        // The Device daemon restarted the Device app at its start: the link
        // open then belongs to the one being stopped.
        let mut run = Run::with(true, None);

        assert_eq!(
            run.link(1, LinkEvent::Ended(LinkId(7))),
            Verdict::WaitUntil(run.t0 + Duration::from_secs(60))
        );
        run.app_draws();
        assert_eq!(run.timer(32), Verdict::Confirm);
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
        let mut rule = ConfirmRule::start(t0, true, current);

        assert_eq!(events.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(
            rule.on(
                ConfirmEvent::App(TrialEvent::Timer),
                t0 + Duration::from_secs(29)
            ),
            Verdict::WaitUntil(t0 + Duration::from_secs(30))
        );
        assert_eq!(
            rule.on(
                ConfirmEvent::App(TrialEvent::Timer),
                t0 + Duration::from_secs(30)
            ),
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
        let mut rule = ConfirmRule::start(t0, true, current);

        drop(app);

        let ended = events.try_recv().unwrap();
        assert_eq!(
            rule.on(
                ConfirmEvent::App(TrialEvent::Link(ended)),
                t0 + Duration::from_secs(2)
            ),
            Verdict::GiveUp(RollbackReason::Crashed)
        );
    }
}
