//! The Device app's side of systemd's supervision (ticket 20): `READY=1` at
//! the first turn of the Slint event loop, then `WATCHDOG=1` from a timer of
//! that loop. When the UI thread hangs, the heartbeat stops with it and
//! systemd restarts the Device app; a thread of its own would keep beating
//! through the hang. Only the UI thread is covered: the local socket thread
//! and the input readers can hang without the watchdog noticing.

use device_watchdog::Supervisor;
use std::time::Duration;

/// The timers that tell systemd; dropping it stops them. Keep it for as
/// long as the event loop runs.
#[must_use = "dropping the Supervision stops READY=1 and the heartbeat"]
pub struct Supervision {
    _first_turn: slint::Timer,
    heartbeats: Option<slint::Timer>,
}

impl std::fmt::Debug for Supervision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Supervision")
            .field("heartbeats", &self.heartbeats.is_some())
            .finish_non_exhaustive()
    }
}

/// Starts telling `supervisor`: at the first turn of the event loop that
/// the Device app has started (`READY=1`, and a first heartbeat when one is
/// due), then a heartbeat as often as it asks for one. Call it on the UI
/// thread before the event loop runs.
///
/// `READY=1` depends on nothing but the loop turning: with `Type=notify` a
/// Device app that never says it is ready is killed and started again.
/// The event loop draws right after the timers of its first turn, so the
/// first frame follows within milliseconds.
pub fn start(supervisor: &Supervisor) -> Supervision {
    let first_turn = slint::Timer::default();
    let ready = supervisor.clone();
    first_turn.start(slint::TimerMode::SingleShot, Duration::ZERO, move || {
        ready.ready();
        // The watchdog runs from the start; a slow start must not use up
        // the time before the timer's first beat.
        if ready.heartbeat_every().is_some() {
            ready.heartbeat();
        }
    });
    let heartbeats = supervisor.heartbeat_every().map(|every| {
        let timer = slint::Timer::default();
        let beat = supervisor.clone();
        timer.start(slint::TimerMode::Repeated, every, move || beat.heartbeat());
        timer
    });
    Supervision {
        _first_turn: first_turn,
        heartbeats,
    }
}
