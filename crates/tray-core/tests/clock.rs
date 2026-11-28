//! Seam 1: the computer's Clock travels from the Tray core through the Device
//! daemon to the Device app after every Handshake, and again within a second
//! whenever the Device would otherwise show something else than the
//! computer. The Device daemon keeps it once it has it.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

mod support;

use protocol::local::DaemonMessage;
use protocol::{Clock, MAX_DATE_TEXT, TimeOfDay};
use std::time::{Duration, SystemTime};
use support::{RecordingDeviceApp, spawn_session_with};
use test_support::{RunningDaemon, advance_and_settle, keep_clock_still, start_device_daemon};
use tokio::task::JoinHandle;
use tray_core::clock::{FakeClock, HourCycle, UtcOffset};
use tray_core::media::FakeMediaSource;
use tray_core::volume::FakeVolumeControl;
use tray_core::{Session, SessionError};

/// 2026-11-24 13:05:30 UTC, a Tuesday.
fn tuesday_13_05_30() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_795_525_530)
}
/// 2026-11-24, in days since 1970-01-01.
const TUESDAY: i32 = 20_781;

/// A session running in a task of its own.
type Running = JoinHandle<Result<(), SessionError>>;

fn hours(hours: i32) -> UtcOffset {
    UtcOffset::from_seconds(hours * 3600).unwrap()
}

fn time(hour: u8, minute: u8) -> TimeOfDay {
    TimeOfDay { hour, minute }
}

/// A session between a computer whose clock is `computer` and a Device
/// daemon with a recording Device app.
async fn connected(computer: &FakeClock) -> (RunningDaemon, RecordingDeviceApp, Running) {
    let daemon = start_device_daemon().await;
    let device_app = RecordingDeviceApp::connect(daemon.app_address).await;
    let session = start_session(&daemon, computer).await;
    (daemon, device_app, session)
}

async fn start_session(daemon: &RunningDaemon, computer: &FakeClock) -> Running {
    let session = Session::connect(daemon.tray_address).await.unwrap();
    spawn_session_with(
        session,
        FakeMediaSource::new(),
        FakeVolumeControl::default(),
        computer.clone(),
    )
}

/// Waits for the next Clock that `matches`, failing the test after
/// `PATIENCE`.
async fn clock_where(
    device_app: &mut RecordingDeviceApp,
    what: &str,
    matches: impl Fn(&Clock) -> bool,
) -> Clock {
    match device_app
        .wait_until(
            what,
            |message| matches!(message, DaemonMessage::Clock(clock) if matches(clock)),
        )
        .await
    {
        DaemonMessage::Clock(clock) => clock,
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn the_device_app_gets_the_computers_clock_after_the_handshake() {
    let computer = FakeClock::new(tuesday_13_05_30(), hours(1));
    let (_daemon, mut device_app, _session) = connected(&computer).await;

    let clock = clock_where(&mut device_app, "a Clock", |_| true).await;

    assert_eq!(clock.time_of_day(), time(14, 5));
    assert_eq!(clock.utc_offset(), hours(1));
    assert_eq!(clock.hour_cycle(), &HourCycle::TwentyFour);
    // Today's date and the next days', as the computer writes them.
    assert_eq!(clock.date_text(), Some(format!("Day {TUESDAY}").as_str()));
    assert_eq!(
        clock
            .clone()
            .aged(Duration::from_secs(24 * 3600))
            .date_text(),
        Some(format!("Day {}", TUESDAY + 1).as_str())
    );
}

#[tokio::test(start_paused = true)]
async fn a_time_zone_change_on_the_computer_reaches_the_device_app_within_a_second() {
    let _still = keep_clock_still();
    let computer = FakeClock::new(tuesday_13_05_30(), hours(1));
    let (_daemon, mut device_app, _session) = connected(&computer).await;
    clock_where(&mut device_app, "the first Clock", |_| true).await;

    // Daylight saving time ends.
    computer.set_utc_offset(hours(0));
    advance_and_settle(Duration::from_secs(1)).await;

    let clock = clock_where(&mut device_app, "a Clock at UTC", |clock| {
        clock.utc_offset() == hours(0)
    })
    .await;
    assert_eq!(clock.time_of_day(), time(13, 5));
}

#[tokio::test(start_paused = true)]
async fn a_change_to_12_hours_reaches_the_device_app_within_a_second() {
    let _still = keep_clock_still();
    let computer = FakeClock::new(tuesday_13_05_30(), hours(0));
    let (_daemon, mut device_app, _session) = connected(&computer).await;
    clock_where(&mut device_app, "the first Clock", |_| true).await;

    let twelve = HourCycle::Twelve {
        am: "AM".to_owned(),
        pm: "PM".to_owned(),
    };
    computer.set_hour_cycle(twelve.clone());
    advance_and_settle(Duration::from_secs(1)).await;

    clock_where(&mut device_app, "a Clock in 12 hours", |clock| {
        clock.hour_cycle() == &twelve
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_new_way_of_writing_the_date_reaches_the_device_app_within_a_second() {
    let _still = keep_clock_still();
    let computer = FakeClock::new(tuesday_13_05_30(), hours(0));
    let (_daemon, mut device_app, _session) = connected(&computer).await;
    clock_where(&mut device_app, "the first Clock", |_| true).await;

    // The user switches the computer to another language.
    computer.set_date_label("Tag");
    advance_and_settle(Duration::from_secs(1)).await;

    clock_where(&mut device_app, "a Clock with German dates", |clock| {
        clock.date_text() == Some(format!("Tag {TUESDAY}").as_str())
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_computers_clock_set_reaches_the_device_app_within_a_second() {
    let _still = keep_clock_still();
    let computer = FakeClock::new(tuesday_13_05_30(), hours(0));
    let (_daemon, mut device_app, _session) = connected(&computer).await;
    clock_where(&mut device_app, "the first Clock", |_| true).await;

    computer.set_time(tuesday_13_05_30() + Duration::from_secs(3600));
    advance_and_settle(Duration::from_secs(1)).await;

    clock_where(&mut device_app, "a Clock an hour on", |clock| {
        clock.time_of_day() == time(14, 5)
    })
    .await;
}

#[tokio::test]
async fn a_text_too_long_for_a_clock_reaches_the_device_app_cut_between_characters() {
    // "€" takes 3 bytes, so a cut at MAX_DATE_TEXT (64) bytes would fall
    // inside the 22nd; the longest whole start is 21 of them, 63 bytes.
    let computer = FakeClock::new(tuesday_13_05_30(), hours(0));
    computer.set_date_label(&"€".repeat(22));
    computer.set_hour_cycle(HourCycle::Twelve {
        am: "€".repeat(30),
        pm: "PM".to_owned(),
    });
    let (_daemon, mut device_app, _session) = connected(&computer).await;

    let clock = clock_where(&mut device_app, "a Clock", |_| true).await;

    let longest = "€".repeat(21);
    assert!(longest.len() <= MAX_DATE_TEXT);
    assert!(longest.len() + "€".len() > MAX_DATE_TEXT);
    assert_eq!(clock.date_text(), Some(longest.as_str()));
    assert_eq!(
        clock.hour_cycle(),
        &HourCycle::Twelve {
            am: longest.clone(),
            pm: "PM".to_owned(),
        }
    );
}

#[tokio::test(start_paused = true)]
async fn a_new_day_brings_the_dates_ahead_of_it() {
    let _still = keep_clock_still();
    // A minute before midnight.
    let computer = FakeClock::new(
        tuesday_13_05_30() + Duration::from_secs(10 * 3600 + 53 * 60 + 30),
        hours(0),
    );
    let (_daemon, mut device_app, _session) = connected(&computer).await;
    let first = clock_where(&mut device_app, "the first Clock", |_| true).await;
    assert_eq!(first.time_of_day(), time(23, 59));

    for _ in 0..61 {
        advance_and_settle(Duration::from_secs(1)).await;
    }

    let wednesday = clock_where(&mut device_app, "a Clock on Wednesday", |clock| {
        clock.local_day() == TUESDAY + 1
    })
    .await;
    // The days ahead count from Wednesday now.
    assert_eq!(
        wednesday.dates().last().map(|date| date.day),
        first.dates().last().map(|date| date.day + 1)
    );
}

#[tokio::test(start_paused = true)]
async fn a_clock_the_device_follows_by_itself_is_not_sent_again() {
    let _still = keep_clock_still();
    let computer = FakeClock::new(tuesday_13_05_30(), hours(0));
    let (_daemon, mut device_app, _session) = connected(&computer).await;
    clock_where(&mut device_app, "the first Clock", |_| true).await;

    for _ in 0..5 {
        advance_and_settle(Duration::from_secs(1)).await;
    }
    // Marks the point up to which everything sent has arrived.
    computer.set_utc_offset(hours(2));
    advance_and_settle(Duration::from_secs(1)).await;

    let next = clock_where(&mut device_app, "the next Clock", |_| true).await;
    assert_eq!(
        next.utc_offset(),
        hours(2),
        "a Clock was sent while nothing changed"
    );
}

#[tokio::test(start_paused = true)]
async fn a_computer_clock_before_1970_is_not_sent() {
    let _still = keep_clock_still();
    // A clock not set at all.
    let computer = FakeClock::new(SystemTime::UNIX_EPOCH - Duration::from_secs(3600), hours(0));
    let (_daemon, mut device_app, _session) = connected(&computer).await;

    for _ in 0..3 {
        advance_and_settle(Duration::from_secs(1)).await;
    }
    // Marks the point up to which everything sent has arrived.
    computer.set_time(tuesday_13_05_30());
    advance_and_settle(Duration::from_secs(1)).await;

    let first = clock_where(&mut device_app, "the first Clock", |_| true).await;
    assert_eq!(
        first.time_of_day(),
        time(13, 5),
        "a Clock was sent for a wall time before 1970"
    );
}

#[tokio::test(start_paused = true)]
async fn a_device_app_that_starts_after_the_tray_app_is_gone_still_gets_the_clock_moved_on() {
    let _still = keep_clock_still();
    let computer = FakeClock::new(tuesday_13_05_30(), hours(0));
    let (daemon, mut device_app, session) = connected(&computer).await;
    clock_where(&mut device_app, "the first Clock", |_| true).await;

    session.abort();
    advance_and_settle(Duration::from_secs(5 * 60)).await;
    let mut later_app = RecordingDeviceApp::connect(daemon.app_address).await;

    let clock = clock_where(&mut later_app, "the kept Clock", |_| true).await;
    assert_eq!(clock.time_of_day(), time(13, 10));
}

#[tokio::test]
async fn every_new_session_sends_the_clock_again() {
    let computer = FakeClock::new(tuesday_13_05_30(), hours(0));
    let (daemon, mut device_app, session) = connected(&computer).await;
    clock_where(&mut device_app, "the first Clock", |_| true).await;

    session.abort();
    computer.set_utc_offset(hours(3));
    let _again = start_session(&daemon, &computer).await;

    clock_where(&mut device_app, "the Clock of the new session", |clock| {
        clock.utc_offset() == hours(3)
    })
    .await;
}
