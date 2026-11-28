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

/// The computer's Clock, and whether the Clock screen or Now Playing shows:
/// the Clock once the computer's Clock is known and either the back button
/// chose it or nothing has played (nothing, or paused) for `idle_after`; Now
/// Playing otherwise.
#[derive(Debug)]
pub struct ClockScreen {
    idle_after: Duration,
    /// The computer's Clock as it arrived, and when; `None` until it is
    /// known, and never `None` again after that.
    clock: Option<(Clock, Instant)>,
    /// Chosen with the back button; stays until the back button again.
    chosen: bool,
    /// Since when nothing has played; `None` while something plays.
    idle_since: Option<Instant>,
}

impl ClockScreen {
    /// No Clock known yet, and nothing has played since `now`.
    pub fn new(idle_after: Duration, now: Instant) -> Self {
        Self {
            idle_after,
            clock: None,
            chosen: false,
            idle_since: Some(now),
        }
    }

    /// Takes in the computer's Clock, as it is at `now`.
    pub fn take_in(&mut self, clock: Clock, now: Instant) {
        self.clock = Some((clock, now));
    }

    /// Whether something plays from `now` on.
    pub fn playing(&mut self, playing: bool, now: Instant) {
        if playing {
            self.idle_since = None;
        } else if self.idle_since.is_none() {
            self.idle_since = Some(now);
        }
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
            if self.idle_since.is_some() {
                self.idle_since = Some(now);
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
            self.idle_until().filter(|&until| until > now)
        }
    }

    /// Whether the Clock shows at `now`.
    fn shows(&self, now: Instant) -> bool {
        self.clock.is_some() && (self.chosen || self.idle_until().is_some_and(|until| now >= until))
    }

    /// The computer's Clock as it is at `now`; `None` while it is not known.
    fn clock_at(&self, now: Instant) -> Option<Clock> {
        self.clock
            .as_ref()
            .map(|(clock, arrived)| clock.clone().aged(now.saturating_duration_since(*arrived)))
    }

    /// When the Clock shows by itself, should nothing play until then.
    fn idle_until(&self) -> Option<Instant> {
        self.idle_since.map(|since| since + self.idle_after)
    }
}
