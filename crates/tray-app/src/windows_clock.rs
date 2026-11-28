//! The Windows `ComputerClock`: the wall time, the time zone in force now
//! (daylight saving time included), the user's 12/24 h setting and the way
//! the user's locale writes a long date, read afresh on every call so a
//! change in the Windows settings shows on the next one.

// The time zone and locale functions are C APIs that write into buffers the
// caller supplies: windows-rs marks every call `unsafe`. Each call below
// passes a buffer it owns, sized as the call is told. Only this module
// allows `unsafe_code`; the rest of the Tray app keeps the workspace's deny.
#![allow(unsafe_code)]

use std::time::SystemTime;
use tray_core::clock::{CivilDate, ComputerClock, HourCycle, LocalTime, UtcOffset};
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::Globalization::{
    ENUM_DATE_FORMATS_FLAGS, GetDateFormatEx, GetLocaleInfoEx, LOCALE_SAM, LOCALE_SLONGDATE,
    LOCALE_SPM, LOCALE_SSHORTTIME,
};
use windows::Win32::System::Time::{DYNAMIC_TIME_ZONE_INFORMATION, GetDynamicTimeZoneInformation};
use windows_core::{HSTRING, PCWSTR};

/// What `GetDynamicTimeZoneInformation` returns while standard time is in
/// force (`TIME_ZONE_ID_STANDARD`; windows-rs does not define it).
const TIME_ZONE_ID_STANDARD: u32 = 1;
/// The same while daylight saving time is in force (`TIME_ZONE_ID_DAYLIGHT`).
const TIME_ZONE_ID_DAYLIGHT: u32 = 2;
/// The same when the time zone has no daylight saving time
/// (`TIME_ZONE_ID_UNKNOWN`).
const TIME_ZONE_ID_UNKNOWN: u32 = 0;

/// Large enough for any locale string asked for here: Windows allows 80
/// characters for a time or date format, and a formatted date is shorter
/// than that in every locale.
const BUFFER_LEN: usize = 128;

/// The computer's clock as Windows reports it.
#[derive(Debug, Default)]
pub struct WindowsClock;

impl ComputerClock for WindowsClock {
    fn now(&self) -> LocalTime {
        LocalTime {
            utc: SystemTime::now(),
            utc_offset: utc_offset(),
            hour_cycle: hour_cycle(),
        }
    }

    fn date_text(&self, day: i32) -> Option<String> {
        let picture = without_year(&locale_info(LOCALE_SLONGDATE)?);
        format_date(CivilDate::from_day(day), &picture)
    }
}

/// The UTC offset in force now; UTC when Windows cannot say.
fn utc_offset() -> UtcOffset {
    let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // SAFETY: `zone` is a structure of the type the call writes into.
    let id = unsafe { GetDynamicTimeZoneInformation(&raw mut zone) };
    // UTC = local time + bias, in minutes.
    let bias = match id {
        TIME_ZONE_ID_STANDARD => zone.Bias + zone.StandardBias,
        TIME_ZONE_ID_DAYLIGHT => zone.Bias + zone.DaylightBias,
        TIME_ZONE_ID_UNKNOWN => zone.Bias,
        _ => {
            tracing::debug!("Windows cannot say the time zone; taking UTC");
            return UtcOffset::UTC;
        }
    };
    let Some(seconds) = bias.checked_mul(-60) else {
        tracing::debug!(
            bias,
            "Windows gives a time zone bias out of range; taking UTC"
        );
        return UtcOffset::UTC;
    };
    UtcOffset::from_seconds(seconds).unwrap_or_else(|error| {
        tracing::debug!(%error, "Windows gives a UTC offset out of range; taking UTC");
        UtcOffset::UTC
    })
}

/// The user's 12/24 h setting, from the short time format the taskbar clock
/// uses; 24 hours when Windows cannot say.
fn hour_cycle() -> HourCycle {
    let Some(picture) = locale_info(LOCALE_SSHORTTIME) else {
        tracing::debug!("Windows cannot say the short time format; taking 24 hours");
        return HourCycle::TwentyFour;
    };
    if shows_24_hours(&picture) {
        return HourCycle::TwentyFour;
    }
    HourCycle::Twelve {
        am: marker(LOCALE_SAM, "AM"),
        pm: marker(LOCALE_SPM, "PM"),
    }
}

/// The user's marker for before noon (`LOCALE_SAM`) or after it
/// (`LOCALE_SPM`), named `name` in the log; none when Windows cannot say.
fn marker(item: u32, name: &str) -> String {
    locale_info(item).unwrap_or_else(|| {
        tracing::debug!("Windows cannot say the {name} marker; showing none");
        String::new()
    })
}

/// One item of the user's locale (`LOCALE_*`); `None` when Windows cannot
/// say.
fn locale_info(item: u32) -> Option<String> {
    let mut buffer = [0_u16; BUFFER_LEN];
    // SAFETY: the buffer is ours, and the call is told its length through
    // the slice. A null locale name is LOCALE_NAME_USER_DEFAULT.
    let written = unsafe { GetLocaleInfoEx(PCWSTR::null(), item, Some(&mut buffer)) };
    text_of(&buffer, written)
}

/// `date` written in the user's locale with the format `picture`; `None`
/// for a year Windows cannot write, or when it fails.
fn format_date(date: CivilDate, picture: &str) -> Option<String> {
    let time = SYSTEMTIME {
        wYear: u16::try_from(date.year).ok()?,
        wMonth: date.month.into(),
        wDayOfWeek: date.weekday.into(),
        wDay: date.day.into(),
        ..SYSTEMTIME::default()
    };
    let picture = HSTRING::from(picture);
    let mut buffer = [0_u16; BUFFER_LEN];
    // SAFETY: `time` and `picture` live across the call, and the buffer is
    // ours, its length given through the slice.
    let written = unsafe {
        GetDateFormatEx(
            PCWSTR::null(),
            ENUM_DATE_FORMATS_FLAGS(0),
            Some(&raw const time),
            &picture,
            Some(&mut buffer),
            PCWSTR::null(),
        )
    };
    text_of(&buffer, written)
}

/// The text of a buffer into which Windows wrote `written` characters,
/// the closing null included; `None` for none (the call failed).
fn text_of(buffer: &[u16], written: i32) -> Option<String> {
    let len = usize::try_from(written).ok()?.checked_sub(1)?;
    String::from_utf16(buffer.get(..len)?).ok()
}

/// A piece of a Windows date or time format.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    /// A run of one format letter (`dddd`, `MMMM`, `yyyy`, `HH`), which
    /// Windows replaces.
    Picture(String),
    /// Anything else, as written (quotes included), which Windows keeps.
    Literal(String),
}

/// The letters Windows replaces in date and time formats.
const PICTURE_LETTERS: &str = "dMygHhmst";

/// `format` cut into pictures and literals. Text in single quotes is
/// literal, quotes and all; so is any other character.
fn pieces(format: &str) -> Vec<Piece> {
    let mut pieces: Vec<Piece> = Vec::new();
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        if PICTURE_LETTERS.contains(c) {
            let mut run = c.to_string();
            while chars.peek() == Some(&c) {
                run.extend(chars.next());
            }
            pieces.push(Piece::Picture(run));
            continue;
        }
        let mut literal = c.to_string();
        if c == '\'' {
            // Up to the closing quote; `''` inside is a quote and goes on.
            for next in chars.by_ref() {
                literal.push(next);
                if next == '\'' {
                    break;
                }
            }
        }
        match pieces.last_mut() {
            Some(Piece::Literal(before)) => before.push_str(&literal),
            _ => pieces.push(Piece::Literal(literal)),
        }
    }
    pieces
}

/// A long date format without the year (and era), and without the text
/// that joined them to the rest: the one before them, or after them when
/// they come first. `dddd, MMMM d, yyyy` becomes `dddd, MMMM d`.
fn without_year(format: &str) -> String {
    let mut pieces = pieces(format);
    while let Some(index) = pieces
        .iter()
        .position(|piece| matches!(piece, Piece::Picture(run) if run.starts_with(['y', 'g'])))
    {
        let joint_before = index
            .checked_sub(1)
            .filter(|&before| before > 0 && matches!(pieces[before], Piece::Literal(_)));
        let joint_after =
            Some(index + 1).filter(|&after| matches!(pieces.get(after), Some(Piece::Literal(_))));
        let range = match (joint_before, joint_after) {
            (Some(before), _) => before..index + 1,
            (None, Some(after)) => index..after + 1,
            (None, None) => index..index + 1,
        };
        pieces.drain(range);
    }
    pieces
        .into_iter()
        .map(|piece| match piece {
            Piece::Picture(text) | Piece::Literal(text) => text,
        })
        .collect()
}

/// Whether a time format shows 24 hours (`H`) rather than 12 (`h`).
fn shows_24_hours(format: &str) -> bool {
    pieces(format)
        .iter()
        .any(|piece| matches!(piece, Piece::Picture(run) if run.starts_with('H')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_year_goes_with_the_text_that_joins_it() {
        // English (United States), German, Spanish, Japanese, Chinese.
        assert_eq!(without_year("dddd, MMMM d, yyyy"), "dddd, MMMM d");
        assert_eq!(without_year("dddd, d. MMMM yyyy"), "dddd, d. MMMM");
        assert_eq!(
            without_year("dddd, d' de 'MMMM' de 'yyyy"),
            "dddd, d' de 'MMMM"
        );
        assert_eq!(without_year("yyyy'年'M'月'd'日'"), "M'月'd'日'");
        assert_eq!(without_year("yyyy'年'M'月'd'日' dddd"), "M'月'd'日' dddd");
    }

    #[test]
    fn quoted_letters_are_text_not_pictures() {
        assert_eq!(without_year("'day' d MMMM yyyy"), "'day' d MMMM");
        assert!(!shows_24_hours("h:mm 'Hours'"));
    }

    #[test]
    fn a_format_with_h_shows_24_hours_and_one_with_h_lower_12() {
        assert!(shows_24_hours("HH:mm"));
        assert!(shows_24_hours("H:mm"));
        assert!(!shows_24_hours("h:mm tt"));
        assert!(!shows_24_hours("tt hh:mm"));
    }
}
