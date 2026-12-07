//! When the Device daemon Confirms a Slot on trial: the Device app ran and
//! drew healthily, by the App trial rule ([`Trial`], for a Device app of any
//! version), AND the Device daemon bound its Tray port on the USB address. A
//! Tray app need not be reachable. Pure, like the App trial.
//!
//! A Device app that fails the rule gives the Slot up at once. A port that is
//! never bound is waited for without end: the trial guard reboots the Device
//! after a while, and three boots without a Confirm fall back.

use crate::app_update::{Decision, Trial, TrialEvent};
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
    /// The rule for a Slot that booted on trial, starting `now`.
    pub(crate) fn start(now: Instant) -> Self {
        Self {
            app: Some(Trial::any_version(now)),
            port_bound: false,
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
    use crate::app_update::LinkEvent;
    use crate::app_update::health::LinkId;
    use protocol::SoftwareVersion;
    use std::time::Duration;

    /// A Confirm started at `t0`, fed events at their offsets from it.
    struct Run {
        rule: ConfirmRule,
        t0: Instant,
    }

    impl Run {
        fn new() -> Self {
            let t0 = Instant::now();
            Self {
                rule: ConfirmRule::start(t0),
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
}
