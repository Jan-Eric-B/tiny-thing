//! The computer's Clock as the Device gets it: the wall time a while after it
//! was sent, in the computer's time zone, with the computer's 12/24 h setting
//! and its own text for the date; and what a Clock may hold at all. One that
//! breaks its limits cannot be made, nor read from a message.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use protocol::{
    Clock, ClockError, DateText, HourCycle, MAX_DATE_TEXT, MAX_DATES, MAX_UTC_OFFSET, TimeOfDay,
    UtcOffset,
};
use serde::Serialize;
use std::time::Duration;

/// 2026-11-24 13:05:30 UTC, a Tuesday.
const TUESDAY_13_05_30: Duration = Duration::from_secs(1_795_525_530);
/// 2026-11-24, in days since 1970-01-01.
const TUESDAY: i32 = 20_781;

fn hours(hours: i32) -> UtcOffset {
    UtcOffset::from_seconds(hours * 3600).unwrap()
}

fn clock(utc: Duration, offset: UtcOffset) -> Clock {
    Clock::new(utc, offset, HourCycle::TwentyFour, Vec::new()).unwrap()
}

fn time(hour: u8, minute: u8) -> TimeOfDay {
    TimeOfDay { hour, minute }
}

fn date(day: i32, text: &str) -> DateText {
    DateText {
        day,
        text: text.to_owned(),
    }
}

#[test]
fn the_time_of_day_is_the_wall_time_in_the_computers_time_zone() {
    assert_eq!(clock(TUESDAY_13_05_30, hours(0)).time_of_day(), time(13, 5));
    assert_eq!(clock(TUESDAY_13_05_30, hours(1)).time_of_day(), time(14, 5));
    assert_eq!(clock(TUESDAY_13_05_30, hours(-5)).time_of_day(), time(8, 5));
    let kathmandu = UtcOffset::from_seconds(5 * 3600 + 45 * 60).unwrap();
    assert_eq!(
        clock(TUESDAY_13_05_30, kathmandu).time_of_day(),
        time(18, 50)
    );
}

#[test]
fn the_local_day_turns_at_local_midnight() {
    assert_eq!(clock(TUESDAY_13_05_30, hours(0)).local_day(), TUESDAY);
    // 13:05 UTC is already 00:05 on Wednesday at UTC+11, and still Tuesday
    // at UTC-13 (00:05).
    assert_eq!(clock(TUESDAY_13_05_30, hours(11)).local_day(), TUESDAY + 1);
    assert_eq!(clock(TUESDAY_13_05_30, hours(-13)).local_day(), TUESDAY);
    assert_eq!(clock(TUESDAY_13_05_30, hours(-14)).local_day(), TUESDAY - 1);
}

#[test]
fn the_local_day_is_known_without_a_clock() {
    assert_eq!(hours(11).local_day(TUESDAY_13_05_30), TUESDAY + 1);
    assert_eq!(hours(-14).local_day(TUESDAY_13_05_30), TUESDAY - 1);
    // Far after the year 9999, which no Clock holds.
    assert_eq!(hours(18).local_day(Duration::MAX), i32::MAX);
}

#[test]
fn a_clock_moves_on_with_the_time_since_it_was_sent() {
    let aged = clock(TUESDAY_13_05_30, hours(1)).aged(Duration::from_secs(29 + 11 * 60));

    assert_eq!(aged.time_of_day(), time(14, 16));
    assert_eq!(
        aged.utc(),
        TUESDAY_13_05_30 + Duration::from_secs(29 + 11 * 60)
    );
}

#[test]
fn the_next_minute_is_due_when_the_seconds_run_out() {
    assert_eq!(
        clock(TUESDAY_13_05_30, hours(0)).until_next_minute(),
        Duration::from_secs(30)
    );
    let late = clock(TUESDAY_13_05_30 + Duration::from_millis(29_750), hours(0));
    assert_eq!(late.until_next_minute(), Duration::from_millis(250));
    let on_the_minute = clock(TUESDAY_13_05_30 + Duration::from_secs(30), hours(0));
    assert_eq!(on_the_minute.until_next_minute(), Duration::from_secs(60));
}

#[test]
fn the_date_shown_is_the_computers_text_for_the_local_day() {
    let dates = vec![
        date(TUESDAY, "Tuesday, November 24"),
        date(TUESDAY + 1, "Wednesday, November 25"),
    ];
    let clock = Clock::new(TUESDAY_13_05_30, hours(0), HourCycle::TwentyFour, dates).unwrap();

    assert_eq!(clock.date_text(), Some("Tuesday, November 24"));
    let next_day = clock.clone().aged(Duration::from_secs(11 * 3600));
    assert_eq!(next_day.date_text(), Some("Wednesday, November 25"));
    // Beyond the dates the computer wrote, there is none.
    let two_days_on = clock.aged(Duration::from_secs(35 * 3600));
    assert_eq!(two_days_on.date_text(), None);
}

#[test]
fn a_clock_beyond_its_limits_cannot_be_made() {
    assert_eq!(
        UtcOffset::from_seconds(MAX_UTC_OFFSET + 1),
        Err(ClockError::OffsetOutOfRange(MAX_UTC_OFFSET + 1))
    );
    assert_eq!(
        UtcOffset::from_seconds(-MAX_UTC_OFFSET - 1),
        Err(ClockError::OffsetOutOfRange(-MAX_UTC_OFFSET - 1))
    );

    let too_many = (0..=i32::try_from(MAX_DATES).unwrap())
        .map(|day| date(TUESDAY + day, "a day"))
        .collect();
    assert_eq!(
        Clock::new(TUESDAY_13_05_30, hours(0), HourCycle::TwentyFour, too_many),
        Err(ClockError::TooManyDates)
    );

    let too_long = vec![date(TUESDAY, &"x".repeat(MAX_DATE_TEXT + 1))];
    assert_eq!(
        Clock::new(TUESDAY_13_05_30, hours(0), HourCycle::TwentyFour, too_long),
        Err(ClockError::TextTooLong)
    );

    let long_marker = HourCycle::Twelve {
        am: "x".repeat(MAX_DATE_TEXT + 1),
        pm: "PM".to_owned(),
    };
    assert_eq!(
        Clock::new(TUESDAY_13_05_30, hours(0), long_marker, Vec::new()),
        Err(ClockError::TextTooLong)
    );

    assert_eq!(
        Clock::new(Duration::MAX, hours(0), HourCycle::TwentyFour, Vec::new()),
        Err(ClockError::TimeOutOfRange)
    );
}

/// A Clock as a peer could put it on the wire, unchecked: the same fields in
/// the same order as [`Clock`].
#[derive(Serialize)]
struct WireClock {
    utc: Duration,
    utc_offset: i32,
    hour_cycle: WireHourCycle,
    dates: Vec<(i32, String)>,
}

#[derive(Serialize)]
enum WireHourCycle {
    #[allow(dead_code, reason = "the variant index is what goes on the wire")]
    TwentyFour,
    Twelve {
        am: String,
        pm: String,
    },
}

fn read(wire: &WireClock) -> Result<Clock, postcard::Error> {
    postcard::from_bytes(&postcard::to_allocvec(wire).unwrap())
}

#[test]
fn a_clock_beyond_its_limits_cannot_be_read() {
    let twelve = || WireHourCycle::Twelve {
        am: "AM".to_owned(),
        pm: "PM".to_owned(),
    };
    let wire = |utc_offset, dates| WireClock {
        utc: TUESDAY_13_05_30,
        utc_offset,
        hour_cycle: twelve(),
        dates,
    };

    let fine = read(&wire(3600, vec![(TUESDAY, "Tuesday".to_owned())])).unwrap();
    assert_eq!(fine.time_of_day(), time(14, 5));
    assert_eq!(fine.date_text(), Some("Tuesday"));
    assert!(matches!(fine.hour_cycle(), HourCycle::Twelve { .. }));

    assert!(read(&wire(MAX_UTC_OFFSET + 1, Vec::new())).is_err());
    let too_many = (0..=i32::try_from(MAX_DATES).unwrap())
        .map(|day| (TUESDAY + day, "a day".to_owned()))
        .collect();
    assert!(read(&wire(0, too_many)).is_err());
    assert!(read(&wire(0, vec![(TUESDAY, "x".repeat(MAX_DATE_TEXT + 1))])).is_err());
}

#[test]
fn a_clock_survives_the_wire() {
    let sent = Clock::new(
        TUESDAY_13_05_30,
        hours(-5),
        HourCycle::Twelve {
            am: "AM".to_owned(),
            pm: "PM".to_owned(),
        },
        vec![date(TUESDAY, "Tuesday, November 24")],
    )
    .unwrap();

    let received: Clock = postcard::from_bytes(&postcard::to_allocvec(&sent).unwrap()).unwrap();

    assert_eq!(received, sent);
}
