//! The Tray app's log files can never grow without bound: at most 5 files of
//! 2 MB, rotated on whole lines, the oldest replaced.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use std::io::Write;
use std::path::Path;
use test_support::TempFolder;
use tracing_subscriber::fmt::MakeWriter;
use tray_core::log_files::{MAX_LOG_FILE_SIZE, MAX_LOG_FILES, RollingLog};

/// The log files in `folder`, the newest first.
fn files(folder: &Path) -> Vec<(String, String)> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    // `tinything.log` is the newest, then `tinything.1.log` and so on.
    names.sort_by_key(|name| {
        name.split('.')
            .nth(1)
            .and_then(|part| part.parse::<usize>().ok())
            .unwrap_or(0)
    });
    names
        .into_iter()
        .map(|name| {
            let text = std::fs::read_to_string(folder.join(&name)).unwrap();
            (name, text)
        })
        .collect()
}

fn total_size(folder: &Path) -> u64 {
    // `std::fs::metadata`, not the directory entry's: Windows lists the size
    // of a file that is open for appending as it was when it was opened.
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| std::fs::metadata(entry.unwrap().path()).unwrap().len())
        .sum()
}

/// Writes `line` and a line end as one event does.
fn log(log: &RollingLog, line: &str) {
    let mut writer = log.make_writer();
    writeln!(writer, "{line}").unwrap();
}

/// A line of exactly `length` bytes with its number, line end included.
fn numbered(number: usize, length: usize) -> String {
    let head = format!("line {number:06} ");
    format!("{head}{}", "-".repeat(length - head.len() - 1))
}

#[test]
fn the_limits_are_five_files_of_two_megabytes() {
    assert_eq!(MAX_LOG_FILES, 5);
    assert_eq!(MAX_LOG_FILE_SIZE, 2 * 1024 * 1024);
}

#[test]
fn writing_far_past_the_cap_keeps_total_size_bounded() {
    let folder = TempFolder::new("log-files");
    let rolling = RollingLog::open(folder.path()).unwrap();

    // 40 MB in lines of 1 KiB: four times what all the files may hold.
    for number in 0..40_000 {
        log(&rolling, &numbered(number, 1024));
    }

    let size = total_size(folder.path());
    assert!(
        size <= MAX_LOG_FILES as u64 * MAX_LOG_FILE_SIZE,
        "{size} bytes"
    );
    assert!(
        size > (MAX_LOG_FILES as u64 - 1) * MAX_LOG_FILE_SIZE,
        "the cap is used, not undershot: {size} bytes"
    );
    assert!(files(folder.path()).len() <= MAX_LOG_FILES);
}

#[test]
fn keeps_at_most_five_files() {
    let folder = TempFolder::new("log-files");
    let rolling = RollingLog::with_limits(folder.path(), MAX_LOG_FILES, 1000).unwrap();

    for number in 0..200 {
        log(&rolling, &numbered(number, 100));
    }

    assert_eq!(files(folder.path()).len(), MAX_LOG_FILES);
}

#[test]
fn never_splits_a_line_across_files() {
    let folder = TempFolder::new("log-files");
    let rolling = RollingLog::with_limits(folder.path(), 3, 1000).unwrap();

    // Lines of different lengths, so no file ends exactly at its cap.
    for number in 0..300 {
        log(&rolling, &numbered(number, 60 + number % 37));
    }

    let files = files(folder.path());
    assert_eq!(files.len(), 3);
    let mut previous = None;
    // Oldest file first: the lines run on without a gap or a cut.
    for (name, text) in files.iter().rev() {
        assert!(text.len() <= 1000, "{name} is {} bytes", text.len());
        assert!(text.ends_with('\n'), "{name} ends in the middle of a line");
        for line in text.lines() {
            assert!(line.starts_with("line "), "{name}: {line:?}");
            assert!(line.ends_with('-'), "{name}: cut line {line:?}");
            let number: usize = line[5..11].parse().unwrap();
            if let Some(previous) = previous {
                assert_eq!(number, previous + 1, "{name}: a gap before {line:?}");
            }
            previous = Some(number);
        }
    }
    assert_eq!(previous, Some(299), "the newest line is in the newest file");
}

#[test]
fn a_line_written_in_pieces_is_one_line() {
    let folder = TempFolder::new("log-files");
    let rolling = RollingLog::with_limits(folder.path(), 2, 100).unwrap();

    let mut writer = rolling.make_writer();
    writer.write_all(b"first half, ").unwrap();
    writer.write_all(b"second half\nnext line\n").unwrap();
    drop(writer);

    let files = files(folder.path());
    assert_eq!(files[0].1, "first half, second half\nnext line\n");
}

#[test]
fn starts_a_new_file_when_one_is_full() {
    let folder = TempFolder::new("log-files");
    let rolling = RollingLog::with_limits(folder.path(), MAX_LOG_FILES, 1000).unwrap();
    // Ten lines of 100 bytes fill a file exactly.
    for number in 0..10 {
        log(&rolling, &numbered(number, 100));
    }
    assert_eq!(files(folder.path()).len(), 1, "full, not yet rolled over");

    log(&rolling, &numbered(10, 100));

    let files = files(folder.path());
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].0, "tinything.log");
    assert_eq!(
        files[0].1,
        format!("{}\n", numbered(10, 100)),
        "the new file"
    );
    assert_eq!(files[1].0, "tinything.1.log");
    assert_eq!(files[1].1.lines().count(), 10, "the full one, whole");
}

#[test]
fn a_line_longer_than_a_file_is_cut_to_fit_one() {
    let folder = TempFolder::new("log-files");
    let rolling = RollingLog::with_limits(folder.path(), 2, 200).unwrap();

    log(&rolling, "short");
    log(&rolling, &"x".repeat(1000));

    let size = total_size(folder.path());
    assert!(size <= 2 * 200, "{size} bytes");
    assert!(files(folder.path())[0].1.ends_with('\n'));
}

#[test]
fn a_restart_carries_on_in_the_file_it_left_off() {
    let folder = TempFolder::new("log-files");
    {
        let rolling = RollingLog::with_limits(folder.path(), 3, 1000).unwrap();
        log(&rolling, "before the restart");
    }

    let rolling = RollingLog::with_limits(folder.path(), 3, 1000).unwrap();
    log(&rolling, "after the restart");

    let files = files(folder.path());
    assert_eq!(files.len(), 1, "no new file for a restart");
    assert_eq!(files[0].1, "before the restart\nafter the restart\n");
}

#[test]
fn a_restart_counts_what_the_file_already_holds() {
    let folder = TempFolder::new("log-files");
    {
        let rolling = RollingLog::with_limits(folder.path(), 3, 1000).unwrap();
        for number in 0..9 {
            log(&rolling, &numbered(number, 100));
        }
    }

    let rolling = RollingLog::with_limits(folder.path(), 3, 1000).unwrap();
    log(&rolling, &numbered(9, 100));
    log(&rolling, &numbered(10, 100));

    let files = files(folder.path());
    assert_eq!(files.len(), 2, "the file filled up and rolled over");
    assert!(files.iter().all(|(_, text)| text.len() <= 1000));
}

#[test]
fn a_folder_that_is_not_there_is_made() {
    let folder = TempFolder::new("log-files");

    let rolling = RollingLog::open(folder.path().join("logs").join("tray")).unwrap();
    log(&rolling, "hello");

    assert!(
        folder
            .path()
            .join("logs")
            .join("tray")
            .join("tinything.log")
            .is_file()
    );
}

#[test]
fn a_blocked_rotation_loses_no_line_and_the_file_stays_bounded() {
    let folder = TempFolder::new("log-files");
    let rolling = RollingLog::with_limits(folder.path(), 2, 1000).unwrap();
    // The place the full file would move to is taken by something that cannot
    // be replaced (a folder; on Windows a file someone holds open does the
    // same), so every rotation fails.
    std::fs::create_dir(folder.path().join("tinything.1.log")).unwrap();

    for number in 0..40 {
        log(&rolling, &numbered(number, 100));

        let size = std::fs::metadata(folder.path().join("tinything.log"))
            .unwrap()
            .len();
        assert!(size <= 1000, "{size} bytes after line {number}");
        let text = std::fs::read_to_string(folder.path().join("tinything.log")).unwrap();
        assert!(
            text.ends_with(&format!("{}\n", numbered(number, 100))),
            "line {number} was written"
        );
    }
}

#[test]
fn rotation_carries_on_once_what_blocked_it_is_gone() {
    let folder = TempFolder::new("log-files");
    let rolling = RollingLog::with_limits(folder.path(), 2, 1000).unwrap();
    std::fs::create_dir(folder.path().join("tinything.1.log")).unwrap();
    for number in 0..25 {
        log(&rolling, &numbered(number, 100));
    }
    std::fs::remove_dir(folder.path().join("tinything.1.log")).unwrap();

    for number in 25..45 {
        log(&rolling, &numbered(number, 100));
    }

    let files = files(folder.path());
    assert_eq!(files.len(), 2, "the old file and the current one");
    assert_eq!(files[0].0, "tinything.log");
    assert_eq!(files[1].0, "tinything.1.log");
    assert!(
        files[1]
            .1
            .lines()
            .all(|line| line.starts_with("line ") && line.ends_with('-'))
    );
    assert!(files[0].1.ends_with(&format!("{}\n", numbered(44, 100))));
    assert!(total_size(folder.path()) <= 2 * 1000);
}

#[test]
fn a_folder_that_cannot_be_made_is_an_error_not_a_panic() {
    let folder = TempFolder::new("log-files");
    let a_file = folder.path().join("not-a-folder");
    std::fs::write(&a_file, "x").unwrap();

    assert!(RollingLog::open(a_file.join("logs")).is_err());
    assert!(RollingLog::open(&a_file).is_err());
}
