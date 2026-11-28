use serde::{Deserialize, Serialize};
use std::time::Duration;

/// The largest UTC offset a [`UtcOffset`] holds, in seconds: 18 hours either
/// way, more than any time zone uses.
pub const MAX_UTC_OFFSET: i32 = 18 * 60 * 60;

/// The most dates a [`Clock`] carries: the computer writes today's and the
/// next days' ahead, so the Device can turn the date at midnight by itself.
pub const MAX_DATES: usize = 8;

/// The longest text in a [`Clock`], in bytes: a date, or an AM or PM marker.
pub const MAX_DATE_TEXT: usize = 64;

/// The latest wall time a [`Clock`] holds: the end of the year 9999, in
/// seconds since 1970-01-01 UTC.
const MAX_UTC_SECONDS: u64 = 253_402_300_800;

const SECONDS_PER_DAY: i64 = 24 * 60 * 60;

/// The computer's wall time, as the Device shows it on the Clock.
///
/// The wall time is the one at the moment the message is sent; the receiver
/// moves it on from the moment it arrives, on its own monotonic clock
/// ([`Clock::aged`]), as it does with [`Progress`](crate::Progress). The
/// Device has no time of its own to compare it with.
///
/// The UTC offset is the one in force when it is sent: a change of daylight
/// saving time or of time zone on the computer reaches the Device with the
/// next Clock the Tray app sends.
///
/// Checked when it is made and when it is read from a message.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "UncheckedClock")]
pub struct Clock {
    /// Since 1970-01-01 UTC.
    utc: Duration,
    utc_offset: UtcOffset,
    hour_cycle: HourCycle,
    dates: Vec<DateText>,
}

/// How a [`Clock`] would break its limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ClockError {
    #[error("a UTC offset of {0} s is more than {MAX_UTC_OFFSET} s either way")]
    OffsetOutOfRange(i32),
    #[error("the wall time is after the year 9999")]
    TimeOutOfRange,
    #[error("more than {MAX_DATES} dates")]
    TooManyDates,
    #[error("a date or AM/PM marker is longer than {MAX_DATE_TEXT} bytes")]
    TextTooLong,
}

/// The difference between the computer's local time and UTC, within
/// [`MAX_UTC_OFFSET`] either way: local time = UTC + offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(try_from = "i32", into = "i32")]
pub struct UtcOffset(i32);

impl UtcOffset {
    /// UTC itself.
    pub const UTC: Self = Self(0);

    /// `seconds` ahead of UTC (behind for a negative number).
    pub const fn from_seconds(seconds: i32) -> Result<Self, ClockError> {
        if seconds.abs() <= MAX_UTC_OFFSET {
            Ok(Self(seconds))
        } else {
            Err(ClockError::OffsetOutOfRange(seconds))
        }
    }

    /// Seconds ahead of UTC (behind for a negative number).
    pub const fn seconds(self) -> i32 {
        self.0
    }

    /// The local date at the wall time `utc` (since 1970-01-01 UTC) at this
    /// offset, in days since 1970-01-01; `i32::MAX` for a wall time too far
    /// ahead for that, far after the year 9999.
    pub fn local_day(self, utc: Duration) -> i32 {
        // At most about 2.9 million days up to the year 9999.
        i32::try_from(self.local_seconds(utc).div_euclid(SECONDS_PER_DAY)).unwrap_or(i32::MAX)
    }

    /// Seconds since 1970-01-01 in local time at the wall time `utc`; never
    /// negative for long enough to matter, and at most `i64::MAX`.
    fn local_seconds(self, utc: Duration) -> i64 {
        i64::try_from(utc.as_secs())
            .unwrap_or(i64::MAX)
            .saturating_add(i64::from(self.0))
    }
}

impl TryFrom<i32> for UtcOffset {
    type Error = ClockError;

    fn try_from(seconds: i32) -> Result<Self, ClockError> {
        Self::from_seconds(seconds)
    }
}

impl From<UtcOffset> for i32 {
    fn from(offset: UtcOffset) -> Self {
        offset.0
    }
}

/// Whether the computer shows the time in 24 hours or in 12 with a marker.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HourCycle {
    /// `0:00` to `23:59`.
    TwentyFour,
    /// `12:00` to `11:59`, with the computer's own markers for before and
    /// after noon.
    Twelve { am: String, pm: String },
}

/// The computer's text for one date, as it writes it on its own clock
/// (weekday, day and month in its language, without the year).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DateText {
    /// The local date, in days since 1970-01-01.
    pub day: i32,
    pub text: String,
}

/// A time of day on a 24-hour clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TimeOfDay {
    /// 0 to 23.
    pub hour: u8,
    /// 0 to 59.
    pub minute: u8,
}

impl Clock {
    /// The wall time `utc` (since 1970-01-01 UTC) at `utc_offset`, shown
    /// with `hour_cycle`, and the computer's text for the `dates` around it.
    /// Refused for a time after the year 9999, more than [`MAX_DATES`]
    /// dates, or a text longer than [`MAX_DATE_TEXT`].
    pub fn new(
        utc: Duration,
        utc_offset: UtcOffset,
        hour_cycle: HourCycle,
        dates: Vec<DateText>,
    ) -> Result<Self, ClockError> {
        if utc.as_secs() > MAX_UTC_SECONDS {
            return Err(ClockError::TimeOutOfRange);
        }
        if dates.len() > MAX_DATES {
            return Err(ClockError::TooManyDates);
        }
        let markers: &[&String] = match &hour_cycle {
            HourCycle::TwentyFour => &[],
            HourCycle::Twelve { am, pm } => &[am, pm],
        };
        let too_long = markers
            .iter()
            .map(|marker| marker.len())
            .chain(dates.iter().map(|date| date.text.len()));
        if too_long.into_iter().any(|len| len > MAX_DATE_TEXT) {
            return Err(ClockError::TextTooLong);
        }
        Ok(Self {
            utc,
            utc_offset,
            hour_cycle,
            dates,
        })
    }

    /// The wall time, since 1970-01-01 UTC.
    pub fn utc(&self) -> Duration {
        self.utc
    }

    pub fn utc_offset(&self) -> UtcOffset {
        self.utc_offset
    }

    pub fn hour_cycle(&self) -> &HourCycle {
        &self.hour_cycle
    }

    pub fn dates(&self) -> &[DateText] {
        &self.dates
    }

    /// This Clock `elapsed` later; at most the end of the year 9999.
    #[must_use]
    pub fn aged(mut self, elapsed: Duration) -> Self {
        self.utc = self
            .utc
            .saturating_add(elapsed)
            .min(Duration::from_secs(MAX_UTC_SECONDS));
        self
    }

    /// The local date, in days since 1970-01-01 ([`UtcOffset::local_day`]).
    pub fn local_day(&self) -> i32 {
        self.utc_offset.local_day(self.utc)
    }

    /// The local time of day, to the minute.
    pub fn time_of_day(&self) -> TimeOfDay {
        // The wall time is at most MAX_UTC_SECONDS, checked on making, so
        // this is far inside an `i64`.
        let seconds = self
            .utc_offset
            .local_seconds(self.utc)
            .rem_euclid(SECONDS_PER_DAY);
        // Below 24 and 60.
        TimeOfDay {
            hour: u8::try_from(seconds / 3600).unwrap_or(0),
            minute: u8::try_from(seconds / 60 % 60).unwrap_or(0),
        }
    }

    /// How long until the minute shown changes: a full minute on the minute.
    pub fn until_next_minute(&self) -> Duration {
        let into_minute = Duration::from_secs(self.utc.as_secs() % 60)
            + Duration::from_nanos(self.utc.subsec_nanos().into());
        Duration::from_secs(60) - into_minute
    }

    /// The computer's text for the local date; `None` when it wrote none for
    /// it (the Device has been on its own for longer than the dates reach).
    pub fn date_text(&self) -> Option<&str> {
        let today = self.local_day();
        self.dates
            .iter()
            .find(|date| date.day == today)
            .map(|date| date.text.as_str())
    }
}

/// A [`Clock`] as read from a message, before it is checked: the same fields
/// in the same order, so it reads what a `Clock` writes.
#[derive(Deserialize)]
struct UncheckedClock {
    utc: Duration,
    utc_offset: UtcOffset,
    hour_cycle: HourCycle,
    dates: Vec<DateText>,
}

impl TryFrom<UncheckedClock> for Clock {
    type Error = ClockError;

    fn try_from(unchecked: UncheckedClock) -> Result<Self, ClockError> {
        let UncheckedClock {
            utc,
            utc_offset,
            hour_cycle,
            dates,
        } = unchecked;
        Self::new(utc, utc_offset, hour_cycle, dates)
    }
}
