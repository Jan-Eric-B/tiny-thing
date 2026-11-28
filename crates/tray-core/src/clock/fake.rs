use super::{ComputerClock, HourCycle, LocalTime, UtcOffset};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;
use tokio::time::Instant;

/// A [`ComputerClock`] whose settings are set by hand, for tests and for
/// running the Tray core against the Simulator.
///
/// Its wall time moves on with Tokio's clock from the time it was set to, so
/// a test with a paused clock moves it with `tokio::time::advance`, and
/// outside a test it moves in real time. It writes the date `day` as
/// `"<label> <day>"`, the label `Day` until set otherwise.
/// Clones share the same settings.
#[derive(Debug, Clone)]
pub struct FakeClock {
    shared: Arc<Mutex<Settings>>,
}

#[derive(Debug)]
struct Settings {
    /// The wall time at `set_at`.
    time: SystemTime,
    set_at: Instant,
    utc_offset: UtcOffset,
    hour_cycle: HourCycle,
    date_label: String,
}

impl FakeClock {
    /// A computer whose clock is at `time` now, at `utc_offset`, in 24 hours.
    pub fn new(time: SystemTime, utc_offset: UtcOffset) -> Self {
        Self {
            shared: Arc::new(Mutex::new(Settings {
                time,
                set_at: Instant::now(),
                utc_offset,
                hour_cycle: HourCycle::TwentyFour,
                date_label: "Day".to_owned(),
            })),
        }
    }

    /// Sets the computer's clock to `time`, as the user or a time server
    /// would.
    pub fn set_time(&self, time: SystemTime) {
        let mut settings = self.lock();
        settings.time = time;
        settings.set_at = Instant::now();
    }

    /// Changes the UTC offset, as a change of time zone or daylight saving
    /// time does.
    pub fn set_utc_offset(&self, utc_offset: UtcOffset) {
        self.lock().utc_offset = utc_offset;
    }

    /// Changes the 12/24 h setting.
    pub fn set_hour_cycle(&self, hour_cycle: HourCycle) {
        self.lock().hour_cycle = hour_cycle;
    }

    /// Changes the way dates are written, as a change of language does.
    pub fn set_date_label(&self, label: &str) {
        label.clone_into(&mut self.lock().date_label);
    }

    fn lock(&self) -> MutexGuard<'_, Settings> {
        // Plain values, consistent even if a holder panicked.
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Default for FakeClock {
    /// The computer's real time now, at UTC.
    fn default() -> Self {
        Self::new(SystemTime::now(), UtcOffset::UTC)
    }
}

impl ComputerClock for FakeClock {
    fn now(&self) -> LocalTime {
        let settings = self.lock();
        LocalTime {
            utc: settings.time + settings.set_at.elapsed(),
            utc_offset: settings.utc_offset,
            hour_cycle: settings.hour_cycle.clone(),
        }
    }

    fn date_text(&self, day: i32) -> Option<String> {
        Some(format!("{} {day}", self.lock().date_label))
    }
}
