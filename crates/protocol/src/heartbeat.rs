//! Heartbeats: how both ends of a connection between the Tray app and the
//! Device daemon notice that the other end is gone even when the connection
//! still looks open (USB unplugged, computer asleep, a Device that hangs).
//!
//! Each side sends a heartbeat every [`HEARTBEAT_INTERVAL`] ([`heartbeats`])
//! and counts a connection as dead after [`SILENT_INTERVALS`] intervals in a
//! row without any message from the other side ([`Silence`]).

use std::time::Duration;
use tokio::time::{Instant, Interval, MissedTickBehavior};

/// How often each side sends a heartbeat.
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(1);

/// How many heartbeat intervals in a row without a message make a
/// connection dead: 3 seconds of silence. Two heartbeats may go missing or
/// arrive late without ending a connection that is still alive.
pub const SILENT_INTERVALS: u32 = 3;

/// When to send the next heartbeat: every [`HEARTBEAT_INTERVAL`], starting
/// one interval from now. Heartbeats missed while this side was not running
/// (the computer asleep) are not made up: one goes out at once on waking,
/// the next one an interval later.
pub fn heartbeats() -> Interval {
    let mut ticks =
        tokio::time::interval_at(Instant::now() + HEARTBEAT_INTERVAL, HEARTBEAT_INTERVAL);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ticks
}

/// How long the other side of a connection has been silent.
///
/// Silence is counted in heartbeat intervals that this side saw pass, not in
/// time: a pause of this side itself (the computer asleep, the process
/// stalled) counts as one interval, so this side does not blame the other
/// for its own pause. The other side sees the real silence and ends the
/// connection from there; and a heartbeat sent on waking into a connection
/// the other side has ended fails at once.
#[derive(Debug)]
pub struct Silence {
    ticks: Interval,
    /// Intervals in a row without a message.
    silent: u32,
}

impl Silence {
    /// Silence from now on.
    pub fn new() -> Self {
        Self {
            // Counts silent intervals on the heartbeat schedule.
            ticks: heartbeats(),
            silent: 0,
        }
    }

    /// A message arrived: the silence starts over.
    pub fn heard(&mut self) {
        self.silent = 0;
        self.ticks.reset();
    }

    /// Finishes once the other side has been silent for
    /// [`SILENT_INTERVALS`] intervals, which makes the connection dead.
    ///
    /// # Cancel safety
    ///
    /// Cancel-safe: the intervals counted so far stay counted, so this can
    /// race the reading of messages in a `select!`.
    pub async fn dead(&mut self) {
        while self.silent < SILENT_INTERVALS {
            self.ticks.tick().await;
            self.silent += 1;
        }
    }
}

impl Default for Silence {
    fn default() -> Self {
        Self::new()
    }
}
