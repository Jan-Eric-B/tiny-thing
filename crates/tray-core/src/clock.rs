//! The computer's clock: its wall time, time zone, 12/24 h setting and the
//! way it writes a date.

mod fake;

pub use fake::FakeClock;
pub use protocol::{HourCycle, UtcOffset};

use std::time::SystemTime;

/// The computer's clock as it is right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalTime {
    /// The wall time.
    pub utc: SystemTime,
    /// The UTC offset in force now, daylight saving time included.
    pub utc_offset: UtcOffset,
    /// The user's 12/24 h setting.
    pub hour_cycle: HourCycle,
}

/// The computer's clock, behind an interface so the Tray core runs without a
/// real operating system. Each platform implements it.
///
/// Both are asked once a second, so they must be cheap; they read the
/// computer's settings as they are now, also after the user changed them.
pub trait ComputerClock: Send + Sync {
    /// The wall time with the time zone and 12/24 h setting now.
    fn now(&self) -> LocalTime;

    /// The local date `day` (days since 1970-01-01) as the computer writes
    /// it on its own clock: weekday, day and month in the user's language,
    /// without the year. `None` when it cannot be written.
    fn date_text(&self, day: i32) -> Option<String>;
}

/// A date in the proleptic Gregorian calendar, for writing a day of
/// [`ComputerClock::date_text`] with the platform's own functions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CivilDate {
    pub year: i32,
    /// 1 to 12.
    pub month: u8,
    /// 1 to 31.
    pub day: u8,
    /// 0 (Sunday) to 6 (Saturday).
    pub weekday: u8,
}

impl CivilDate {
    /// The date `day` days after 1970-01-01 (before it, when negative).
    pub fn from_day(day: i32) -> Self {
        // Howard Hinnant's `civil_from_days`, in eras of 400 years from
        // 0000-03-01.
        let z = i64::from(day) + 719_468;
        let era = z.div_euclid(146_097);
        let day_of_era = z.rem_euclid(146_097);
        let year_of_era =
            (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let shifted_month = (5 * day_of_year + 2) / 153;
        let month = if shifted_month < 10 {
            shifted_month + 3
        } else {
            shifted_month - 9
        };
        let year = year_of_era + era * 400 + i64::from(month <= 2);
        // 1970-01-01 was a Thursday.
        let weekday = (i64::from(day) + 4).rem_euclid(7);
        // Each in its range by construction; an i32 day stays within an i32
        // year.
        Self {
            year: i32::try_from(year).unwrap_or(i32::MAX),
            month: u8::try_from(month).unwrap_or(1),
            day: u8::try_from(day_of_year - (153 * shifted_month + 2) / 5 + 1).unwrap_or(1),
            weekday: u8::try_from(weekday).unwrap_or(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::CivilDate;

    fn date(year: i32, month: u8, day: u8, weekday: u8) -> CivilDate {
        CivilDate {
            year,
            month,
            day,
            weekday,
        }
    }

    #[test]
    fn days_since_1970_are_calendar_dates() {
        assert_eq!(CivilDate::from_day(0), date(1970, 1, 1, 4));
        assert_eq!(CivilDate::from_day(-1), date(1969, 12, 31, 3));
        assert_eq!(CivilDate::from_day(11_016), date(2000, 2, 29, 2));
        assert_eq!(CivilDate::from_day(20_781), date(2026, 11, 24, 2));
        assert_eq!(CivilDate::from_day(47_541), date(2100, 3, 1, 1));
    }
}
