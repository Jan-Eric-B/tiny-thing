//! The Device daemon's logs live in RAM only, at most 8 MiB: when the ring is
//! full the oldest whole lines go. The Device app's lines (sent over the local
//! socket) go in the same ring, tagged `app`.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_daemon::RamLog;
use tracing_subscriber::layer::SubscriberExt;

const EIGHT_MEGABYTES: usize = 8 * 1024 * 1024;

/// Runs `logging` with what this thread logs going into `ram`.
fn logging_into<T>(ram: &RamLog, logging: impl FnOnce() -> T) -> T {
    let subscriber = tracing_subscriber::registry().with(ram.layer());
    tracing::subscriber::with_default(subscriber, logging)
}

#[test]
fn the_ring_holds_eight_megabytes() {
    assert_eq!(RamLog::DEFAULT_CAPACITY, EIGHT_MEGABYTES);
}

#[test]
fn ring_never_exceeds_eight_megabytes() {
    let ram = RamLog::new();
    let mut biggest = 0;

    logging_into(&ram, || {
        // About 24 MiB, in lines of about 1 KiB.
        for number in 0..24_000 {
            tracing::info!("line {number} {}", "x".repeat(1000));
            if number % 1000 == 0 {
                biggest = biggest.max(ram.text().len());
            }
        }
    });

    let text = ram.text();
    assert!(text.len() <= EIGHT_MEGABYTES, "{} bytes", text.len());
    assert!(
        text.len() > EIGHT_MEGABYTES - 2048,
        "keeps as much as fits, not less: {} bytes",
        text.len()
    );
    assert!(biggest <= EIGHT_MEGABYTES);
}

#[test]
fn keeps_the_newest_lines() {
    let ram = RamLog::with_capacity(2000);

    logging_into(&ram, || {
        for number in 0..100 {
            tracing::info!("number {number:03}");
        }
    });

    let text = ram.text();
    assert!(text.len() <= 2000);
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines.len() > 10, "{} lines", lines.len());
    assert!(lines.last().unwrap().ends_with("number 099"), "{text}");
    assert!(!text.contains("number 000"), "the oldest are gone");
    // Whole lines only, one after the other without a gap.
    let numbers: Vec<usize> = lines
        .iter()
        .map(|line| line.rsplit("number ").next().unwrap().parse().unwrap())
        .collect();
    assert!(
        numbers.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "{numbers:?}"
    );
    assert!(text.ends_with('\n'));
}

#[test]
fn a_line_longer_than_the_ring_does_not_break_it() {
    let ram = RamLog::with_capacity(500);

    logging_into(&ram, || {
        tracing::info!("short");
        tracing::info!("{}", "y".repeat(5000));
    });

    assert!(ram.text().len() <= 500);
}

#[test]
fn lines_have_the_level_and_the_message() {
    let ram = RamLog::new();

    logging_into(&ram, || tracing::warn!(port = 47800, "cannot listen"));

    let text = ram.text();
    assert!(text.contains("WARN"), "{text}");
    assert!(text.contains("cannot listen"), "{text}");
    assert!(text.contains("port=47800"), "{text}");
    assert!(!text.contains('\u{1b}'), "no color codes: {text:?}");
}

#[test]
fn includes_device_app_lines() {
    let ram = RamLog::new();

    logging_into(&ram, || tracing::info!("daemon says hello"));
    ram.push_app_line("2026-11-29T10:00:00Z  INFO device_app: app says hello");

    let text = ram.text();
    let app_line = text
        .lines()
        .find(|line| line.contains("app says hello"))
        .unwrap();
    assert!(app_line.starts_with("[app] "), "tagged app: {app_line}");
    let daemon_line = text
        .lines()
        .find(|line| line.contains("daemon says hello"))
        .unwrap();
    assert!(!daemon_line.contains("[app]"), "{daemon_line}");
}

#[test]
fn device_app_lines_count_against_the_cap_and_never_hold_a_line_end() {
    let ram = RamLog::with_capacity(300);

    for number in 0..100 {
        ram.push_app_line(&format!("line {number}\nwith a break\r\n"));
    }

    let text = ram.text();
    assert!(text.len() <= 300);
    assert!(
        text.lines().all(|line| line.starts_with("[app] ")),
        "{text}"
    );
}

#[test]
fn a_clone_shares_the_ring() {
    let ram = RamLog::new();
    let other = ram.clone();

    other.push_app_line("from the clone");

    assert!(ram.text().contains("from the clone"));
}

#[test]
fn the_chunks_put_together_are_the_text_and_none_is_bigger_than_asked() {
    let ram = RamLog::new();
    // Lines of different lengths with characters of different widths.
    for number in 0..500 {
        ram.push_app_line(&format!(
            "line {number} {}",
            "\u{1F3B5}x".repeat(number % 40)
        ));
    }

    let chunks: Vec<String> = ram.chunks(100).collect();

    assert_eq!(chunks.concat(), ram.text());
    assert!(
        chunks
            .iter()
            .all(|chunk| !chunk.is_empty() && chunk.len() <= 100)
    );
    assert!(chunks.len() > 100);
}

#[test]
fn a_chunk_is_never_cut_through_a_character() {
    let ram = RamLog::new();
    ram.push_app_line(&"\u{1F3B5}".repeat(50));

    // 7 is not a multiple of 4: every chunk ends on a character.
    let chunks: Vec<String> = ram.chunks(7).collect();

    assert_eq!(chunks.concat(), ram.text());
}

#[test]
fn an_empty_ring_has_no_chunks() {
    assert_eq!(RamLog::new().chunks(100).count(), 0);
}

#[test]
fn chunks_are_a_snapshot_that_later_lines_do_not_change() {
    let ram = RamLog::new();
    ram.push_app_line("before");
    let chunks = ram.chunks(100);

    ram.push_app_line("after");

    assert_eq!(chunks.collect::<String>(), "[app] before\n");
}

#[test]
fn a_device_app_line_longer_than_the_limit_is_cut() {
    let ram = RamLog::new();

    ram.push_app_line(&"y".repeat(protocol::local::MAX_APP_LOG_LINE * 3));
    ram.push_app_line(&"\u{1F3B5}".repeat(protocol::local::MAX_APP_LOG_LINE));

    let lines: Vec<String> = ram.text().lines().map(str::to_owned).collect();
    assert_eq!(lines.len(), 2);
    for line in lines {
        let without_tag = line.strip_prefix("[app] ").unwrap();
        assert!(
            without_tag.len() <= protocol::local::MAX_APP_LOG_LINE,
            "{} bytes",
            without_tag.len()
        );
    }
}
