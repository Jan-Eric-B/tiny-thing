//! The two values of a release: its version and its date.
//!
//! [`Version`] has the same shape as `protocol::SoftwareVersion` (three
//! numbers, no suffix) but is its own type on purpose: the protocol crate
//! pulls in tokio and postcard, which a build-time tool that only edits text
//! files should not compile. The shape (and so the workspace version the
//! Device reports) is what the two must agree on.

use crate::Error;
use std::fmt;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

/// A release version, `major.minor.patch` as in Semantic Versioning. A
/// pre-release or build suffix is not part of it (the Device reports no such
/// suffix either).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    /// The version a git tag `vX.Y.Z` names.
    pub fn from_tag(tag: &str) -> Result<Self, Error> {
        let version = tag
            .strip_prefix('v')
            .ok_or_else(|| Error::BadTag(tag.to_owned()))?;
        version.parse().map_err(|_| Error::BadTag(tag.to_owned()))
    }
}

impl FromStr for Version {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let bad = || Error::BadVersion(text.to_owned());
        let mut parts = text.split('.');
        let (Some(major), Some(minor), Some(patch), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(bad());
        };
        let part = |part: &str| {
            // Semantic Versioning: digits only, no leading zeros.
            let plain = !part.is_empty()
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && (part == "0" || !part.starts_with('0'));
            if plain {
                part.parse().map_err(|_| bad())
            } else {
                Err(bad())
            }
        };
        Ok(Self {
            major: part(major)?,
            minor: part(minor)?,
            patch: part(patch)?,
        })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// A calendar date, as the CHANGELOG writes it: `YYYY-MM-DD`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Date {
    year: i64,
    month: u8,
    day: u8,
}

impl Date {
    /// The date `unix_days` days after 1970-01-01 (proleptic Gregorian
    /// calendar, after Howard Hinnant's `civil_from_days`).
    fn from_unix_days(unix_days: i64) -> Self {
        let shifted = unix_days + 719_468;
        let era = shifted.div_euclid(146_097);
        let day_of_era = shifted.rem_euclid(146_097);
        let year_of_era =
            (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let month_index = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * month_index + 2) / 5 + 1;
        let month = if month_index < 10 {
            month_index + 3
        } else {
            month_index - 9
        };
        let year = year_of_era + era * 400 + i64::from(month <= 2);
        Self {
            year,
            // Both are in range by construction of the algorithm.
            month: u8::try_from(month).unwrap_or(1),
            day: u8::try_from(day).unwrap_or(1),
        }
    }

    /// The UTC date of `time`; the default date of a release.
    pub fn from_system_time(time: SystemTime) -> Self {
        let seconds = match time.duration_since(UNIX_EPOCH) {
            Ok(after) => i64::try_from(after.as_secs()).unwrap_or(i64::MAX),
            Err(_) => 0,
        };
        Self::from_unix_days(seconds.div_euclid(86_400))
    }
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in_month(year: i64, month: u8) -> u8 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl FromStr for Date {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let bad = || Error::BadDate(text.to_owned());
        let digits = |part: &str, length: usize| {
            if part.len() == length && part.bytes().all(|byte| byte.is_ascii_digit()) {
                part.parse::<u32>().map_err(|_| bad())
            } else {
                Err(bad())
            }
        };
        let mut parts = text.split('-');
        let (Some(year), Some(month), Some(day), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(bad());
        };
        let year = i64::from(digits(year, 4)?);
        let month = u8::try_from(digits(month, 2)?).map_err(|_| bad())?;
        let day = u8::try_from(digits(day, 2)?).map_err(|_| bad())?;
        if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
            return Err(bad());
        }
        Ok(Self { year, month, day })
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_version_has_three_plain_numbers() {
        let version: Version = "1.20.3".parse().unwrap();
        assert_eq!(
            version,
            Version {
                major: 1,
                minor: 20,
                patch: 3
            }
        );
        assert_eq!(version.to_string(), "1.20.3");
    }

    #[test]
    fn a_malformed_version_is_refused() {
        for text in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.3-rc.1",
            "1.2.3+b",
            "01.2.3",
            "1.-2.3",
            "a.b.c",
            "v1.2.3",
        ] {
            assert_eq!(
                text.parse::<Version>(),
                Err(Error::BadVersion(text.to_owned())),
                "{text:?}"
            );
        }
    }

    #[test]
    fn versions_compare_by_number_not_by_text() {
        let low: Version = "0.9.0".parse().unwrap();
        let high: Version = "0.10.0".parse().unwrap();
        assert!(low < high);
    }

    #[test]
    fn a_tag_is_a_v_and_a_version() {
        assert_eq!(Version::from_tag("v0.1.0").unwrap().to_string(), "0.1.0");
        for tag in ["0.1.0", "V0.1.0", "v0.1", "refs/tags/v0.1.0"] {
            assert_eq!(
                Version::from_tag(tag),
                Err(Error::BadTag(tag.to_owned())),
                "{tag:?}"
            );
        }
    }

    #[test]
    fn a_date_is_year_month_day() {
        assert_eq!(
            "2026-12-07".parse::<Date>().unwrap().to_string(),
            "2026-12-07"
        );
        assert!("2024-02-29".parse::<Date>().is_ok(), "2024 is a leap year");
    }

    #[test]
    fn an_impossible_or_malformed_date_is_refused() {
        for text in [
            "",
            "2026-13-01",
            "2026-00-10",
            "2026-02-29",
            "2026-04-31",
            "2026-12-00",
            "26-12-07",
            "2026-1-7",
            "2026/12/07",
            "2026-12-07-1",
        ] {
            assert_eq!(
                text.parse::<Date>(),
                Err(Error::BadDate(text.to_owned())),
                "{text:?}"
            );
        }
    }

    #[test]
    fn the_default_date_is_the_utc_date_of_the_clock() {
        let at = |seconds: u64| Date::from_system_time(UNIX_EPOCH + Duration::from_secs(seconds));
        assert_eq!(at(0).to_string(), "1970-01-01");
        assert_eq!(at(951_782_400).to_string(), "2000-02-29");
        assert_eq!(at(1_000_000_000).to_string(), "2001-09-09");
        assert_eq!(at(1_796_601_600).to_string(), "2026-12-07");
        assert_eq!(at(1_796_601_600 + 86_399).to_string(), "2026-12-07");
        assert_eq!(at(1_796_601_600 + 86_400).to_string(), "2026-12-08");
    }
}
