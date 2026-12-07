//! What the Clock screen shows, and when it shows.

use protocol::{Clock, HourCycle, TimeOfDay};
use std::time::{Duration, Instant};

/// The Clock's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Face {
    /// `14:05`, or `2:05` in 12 hours.
    pub time: String,
    /// The computer's marker for before or after noon in 12 hours; empty in
    /// 24 hours.
    pub marker: String,
    /// The computer's text for the date; empty when it wrote none for it.
    pub date: String,
}

impl Face {
    fn of(clock: &Clock) -> Self {
        let TimeOfDay { hour, minute } = clock.time_of_day();
        let (time, marker) = match clock.hour_cycle() {
            HourCycle::TwentyFour => (format!("{hour:02}:{minute:02}"), String::new()),
            HourCycle::Twelve { am, pm } => {
                let marker = if hour < 12 { am } else { pm };
                let hour = match hour % 12 {
                    0 => 12,
                    hour => hour,
                };
                (format!("{hour}:{minute:02}"), marker.clone())
            }
        };
        Self {
            time,
            marker,
            date: clock.date_text().unwrap_or_default().to_owned(),
        }
    }
}

/// What Now Playing has, as far as the Clock goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    /// A song shows and plays.
    Playing,
    /// A song shows and does not play (paused or stopped, or the Device not
    /// Connected), or nothing has been reported yet.
    Paused,
    /// Nothing to show: no Media session, or one without a title.
    Nothing,
}

/// The computer's Clock, and whether the Clock screen or Now Playing shows:
/// the Clock once the computer's Clock is known and either the back button
/// chose it, Now Playing has had nothing to show since it last gave way to
/// the Clock, or a song shown has not played for `idle_after`; Now Playing
/// otherwise.
#[derive(Debug)]
pub struct ClockScreen {
    idle_after: Duration,
    /// The computer's Clock as it arrived, and when; `None` until it is
    /// known, and never `None` again after that.
    clock: Option<(Clock, Instant)>,
    /// Chosen with the back button; stays until the back button again.
    chosen: bool,
    activity: Activity,
    /// When the Clock shows by itself, should nothing play until then: at
    /// once with nothing to show, `idle_after` after a song shown stopped
    /// playing; `None` while something plays.
    idle_until: Option<Instant>,
}

impl ClockScreen {
    /// No Clock known yet, and nothing reported since `now`: the Clock may
    /// show `idle_after` from now, so the Now Playing that the Device daemon
    /// kept does not have to beat the computer's Clock to the screen.
    pub fn new(idle_after: Duration, now: Instant) -> Self {
        Self {
            idle_after,
            clock: None,
            chosen: false,
            activity: Activity::Paused,
            idle_until: Some(now + idle_after),
        }
    }

    /// Takes in the computer's Clock, as it is at `now`.
    pub fn take_in(&mut self, clock: Clock, now: Instant) {
        self.clock = Some((clock, now));
    }

    /// What Now Playing has from `now` on: playing ends the Clock that shows
    /// by itself, a song that stops playing or appears paused starts the
    /// count of `idle_after` towards it, and nothing to show brings it at
    /// once.
    pub fn activity(&mut self, activity: Activity, now: Instant) {
        if activity == self.activity {
            return;
        }
        self.activity = activity;
        self.idle_until = match activity {
            Activity::Playing => None,
            Activity::Paused => Some(now + self.idle_after),
            Activity::Nothing => Some(now),
        };
    }

    /// The back button, at `now`: the Clock gives way to Now Playing, which
    /// shows for at least `idle_after` from now; Now Playing gives way to
    /// the Clock. Before the Clock is known, nothing changes.
    pub fn back(&mut self, now: Instant) {
        if self.clock.is_none() {
            return;
        }
        if self.shows(now) {
            self.chosen = false;
            if self.idle_until.is_some() {
                self.idle_until = Some(now + self.idle_after);
            }
        } else {
            self.chosen = true;
        }
    }

    /// What the Clock shows at `now`; `None` while Now Playing shows.
    pub fn face(&self, now: Instant) -> Option<Face> {
        self.clock_at(now)
            .filter(|_| self.shows(now))
            .map(|clock| Face::of(&clock))
    }

    /// When the screen next changes by itself, should nothing else happen
    /// before: the next minute while the Clock shows, otherwise the moment
    /// the Clock shows for nothing having played; `None` when neither comes.
    pub fn next_change(&self, now: Instant) -> Option<Instant> {
        let clock = self.clock_at(now)?;
        if self.shows(now) {
            Some(now + clock.until_next_minute())
        } else {
            self.idle_until.filter(|&until| until > now)
        }
    }

    /// Whether the Clock shows at `now`.
    fn shows(&self, now: Instant) -> bool {
        self.clock.is_some() && (self.chosen || self.idle_until.is_some_and(|until| now >= until))
    }

    /// The computer's Clock as it is at `now`; `None` while it is not known.
    fn clock_at(&self, now: Instant) -> Option<Clock> {
        self.clock
            .as_ref()
            .map(|(clock, arrived)| clock.clone().aged(now.saturating_duration_since(*arrived)))
    }
}
