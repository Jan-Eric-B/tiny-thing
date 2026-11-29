//! The Device's logs as they travel to the Tray app: in parts, each a message of
//! its own and checked when read, put together by an assembler that bounds what
//! it takes in.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use protocol::{
    CrashReport, CrashReportError, DeviceMessage, LogsAssembler, LogsError, LogsPart,
    MAX_CRASH_REPORT_LEN, MAX_CRASH_REPORT_NAME, MAX_CRASH_REPORTS, MAX_LOGS_PART_TEXT,
    MAX_LOGS_TOTAL, MessageReader, MessageWriter, TrayMessage,
};
use serde::Serialize;

fn crash(name: &str, text: &str) -> CrashReport {
    CrashReport::new(name, text).unwrap()
}

/// `message` as the bytes of a frame's payload, then read back as `Out`.
async fn through_a_frame<In, Out>(message: &In) -> Result<Option<Out>, protocol::FrameError>
where
    In: Serialize + std::fmt::Debug,
    Out: serde::de::DeserializeOwned + std::fmt::Debug,
{
    let payload = postcard::to_stdvec(message).unwrap();
    let mut frame = u32::try_from(payload.len()).unwrap().to_be_bytes().to_vec();
    frame.extend_from_slice(&payload);
    let mut reader = MessageReader::<_, Out>::new(&frame[..]);
    reader.recv().await
}

#[tokio::test]
async fn a_part_is_a_message_like_any_other() {
    let (near, far) = tokio::io::duplex(64 * 1024);
    let mut writer = MessageWriter::<_, DeviceMessage>::new(near);
    let mut reader = MessageReader::<_, DeviceMessage>::new(far);
    let parts = [
        LogsPart::Text("line\n".repeat(100)),
        LogsPart::Text("\u{1F3B5}".repeat(1000)),
        LogsPart::Crash(crash("crash-1764410000-00-device-app.txt", "boom\n")),
        LogsPart::End,
    ];

    for part in &parts {
        writer
            .send(&DeviceMessage::Logs(part.clone()))
            .await
            .unwrap();
        assert_eq!(
            reader.recv().await.unwrap(),
            Some(DeviceMessage::Logs(part.clone()))
        );
    }
}

#[test]
fn the_biggest_part_is_a_small_frame() {
    // Heartbeats can go out between parts because a part is small.
    let part = DeviceMessage::Logs(LogsPart::Text("x".repeat(MAX_LOGS_PART_TEXT)));

    assert!(postcard::to_stdvec(&part).unwrap().len() < 70 * 1024);
}

#[tokio::test]
async fn a_piece_of_text_longer_than_a_part_may_hold_cannot_be_read() {
    let too_long = LogsPart::Text("x".repeat(MAX_LOGS_PART_TEXT + 1));

    let read = through_a_frame::<_, LogsPart>(&too_long).await;

    assert!(read.is_err(), "{read:?}");
}

#[test]
fn a_crash_report_has_a_plain_file_name() {
    for name in [
        "crash-1764410000-00-device-app.txt",
        "a",
        "report_1.txt",
        &"n".repeat(MAX_CRASH_REPORT_NAME),
    ] {
        assert!(CrashReport::new(name, "text").is_ok(), "{name}");
    }
    for (name, why) in [
        ("", CrashReportError::NameEmpty),
        (
            &"n".repeat(MAX_CRASH_REPORT_NAME + 1),
            CrashReportError::NameTooLong,
        ),
        ("../x", CrashReportError::NameCharacters),
        ("..", CrashReportError::NameCharacters),
        (".hidden", CrashReportError::NameCharacters),
        ("a/b.txt", CrashReportError::NameCharacters),
        ("a\\b.txt", CrashReportError::NameCharacters),
        ("C:evil.txt", CrashReportError::NameCharacters),
        ("with space.txt", CrashReportError::NameCharacters),
        ("tab\t.txt", CrashReportError::NameCharacters),
        ("na\u{ef}ve.txt", CrashReportError::NameCharacters),
    ] {
        assert_eq!(CrashReport::new(name, "text"), Err(why), "{name:?}");
    }
}

#[test]
fn a_crash_report_has_a_size_limit() {
    assert!(CrashReport::new("a.txt", "z".repeat(MAX_CRASH_REPORT_LEN)).is_ok());
    assert_eq!(
        CrashReport::new("a.txt", "z".repeat(MAX_CRASH_REPORT_LEN + 1)),
        Err(CrashReportError::TextTooLong)
    );
}

#[test]
fn cutting_a_crash_report_keeps_what_fits_and_not_half_a_character() {
    let text = "\u{1F3B5}".repeat(MAX_CRASH_REPORT_LEN);

    let report = CrashReport::cut("a.txt", text.clone()).unwrap();

    assert!(report.text().len() <= MAX_CRASH_REPORT_LEN);
    assert!(text.starts_with(report.text()));
    assert!(report.text().len() > MAX_CRASH_REPORT_LEN - 4);
}

/// The wire form of a crash report whose fields nobody checked.
#[derive(Serialize, Debug)]
struct UncheckedCrashReport {
    name: String,
    text: String,
}

#[tokio::test]
async fn a_crash_report_that_breaks_the_limits_cannot_be_read() {
    for (name, text) in [
        ("../../outside.txt".to_owned(), "x".to_owned()),
        (String::new(), "x".to_owned()),
        ("n".repeat(MAX_CRASH_REPORT_NAME + 1), "x".to_owned()),
        ("fine.txt".to_owned(), "z".repeat(MAX_CRASH_REPORT_LEN + 1)),
    ] {
        let unchecked = UncheckedCrashReport {
            name: name.clone(),
            text,
        };

        let read = through_a_frame::<_, CrashReport>(&unchecked).await;

        assert!(read.is_err(), "{name:?}");
    }
}

#[tokio::test]
async fn a_crash_report_that_keeps_the_limits_is_read() {
    let unchecked = UncheckedCrashReport {
        name: "crash-1.txt".to_owned(),
        text: "boom".to_owned(),
    };

    let read = through_a_frame::<_, CrashReport>(&unchecked).await;

    assert_eq!(read.unwrap(), Some(crash("crash-1.txt", "boom")));
}

#[test]
fn the_parts_of_an_answer_make_the_logs() {
    let mut assembler = LogsAssembler::new();

    assert_eq!(
        assembler.push(LogsPart::Text("one\ntw".to_owned())),
        Ok(None)
    );
    assert_eq!(
        assembler.push(LogsPart::Text("o\nthree\n".to_owned())),
        Ok(None)
    );
    assert_eq!(
        assembler.push(LogsPart::Crash(crash("crash-1.txt", "boom"))),
        Ok(None)
    );
    let logs = assembler.push(LogsPart::End).unwrap().unwrap();

    assert_eq!(logs.text, "one\ntwo\nthree\n");
    assert_eq!(logs.crash_reports, vec![crash("crash-1.txt", "boom")]);
}

#[test]
fn an_answer_with_nothing_in_it_is_empty_logs() {
    let logs = LogsAssembler::new().push(LogsPart::End).unwrap().unwrap();

    assert_eq!(logs.text, "");
    assert!(logs.crash_reports.is_empty());
}

#[test]
fn the_next_answer_starts_from_nothing() {
    let mut assembler = LogsAssembler::new();
    assembler.push(LogsPart::Text("first".to_owned())).unwrap();
    assembler.push(LogsPart::End).unwrap();
    assembler.push(LogsPart::Text("second".to_owned())).unwrap();

    let logs = assembler.push(LogsPart::End).unwrap().unwrap();

    assert_eq!(logs.text, "second");
}

#[test]
fn an_answer_may_hold_a_full_ring_and_five_crash_reports() {
    let mut assembler = LogsAssembler::new();
    let part = LogsPart::Text("x".repeat(MAX_LOGS_PART_TEXT));
    for _ in 0..(8 * 1024 * 1024 / MAX_LOGS_PART_TEXT) {
        assert_eq!(assembler.push(part.clone()), Ok(None));
    }
    for number in 0..MAX_CRASH_REPORTS {
        let name = format!("crash-{number}.txt");
        let report = CrashReport::new(name, "z".repeat(MAX_CRASH_REPORT_LEN)).unwrap();
        assert_eq!(assembler.push(LogsPart::Crash(report)), Ok(None));
    }

    let logs = assembler.push(LogsPart::End).unwrap().unwrap();

    assert_eq!(logs.text.len(), 8 * 1024 * 1024);
    assert_eq!(logs.crash_reports.len(), MAX_CRASH_REPORTS);
}

#[test]
fn an_answer_that_never_ends_is_refused_at_the_limit_and_starts_over() {
    let mut assembler = LogsAssembler::new();
    let part = LogsPart::Text("x".repeat(MAX_LOGS_PART_TEXT));
    let mut refused = None;

    for _ in 0..=(MAX_LOGS_TOTAL / MAX_LOGS_PART_TEXT) {
        if let Err(error) = assembler.push(part.clone()) {
            refused = Some(error);
            break;
        }
    }

    assert_eq!(refused, Some(LogsError::TooMuch));
    // Nothing of the refused answer is left.
    assembler.push(LogsPart::Text("fresh".to_owned())).unwrap();
    assert_eq!(
        assembler.push(LogsPart::End).unwrap().unwrap().text,
        "fresh"
    );
}

#[test]
fn more_crash_reports_than_the_device_keeps_are_refused() {
    let mut assembler = LogsAssembler::new();
    for number in 0..MAX_CRASH_REPORTS {
        let report = crash(&format!("crash-{number}.txt"), "boom");
        assembler.push(LogsPart::Crash(report)).unwrap();
    }

    let sixth = assembler.push(LogsPart::Crash(crash("crash-6.txt", "boom")));

    assert_eq!(sixth, Err(LogsError::TooManyCrashReports));
}

#[test]
fn a_request_for_logs_is_a_message_of_its_own() {
    let bytes = postcard::to_stdvec(&TrayMessage::RequestLogs).unwrap();

    assert!(bytes.len() < 4);
}
