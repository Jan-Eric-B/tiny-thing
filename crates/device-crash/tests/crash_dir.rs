//! Crash reports on the Device: small files, at most a few, kept across
//! reboots, so a Device that crashed can say why.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_crash::{CrashDir, MAX_CRASH_FILES};
use protocol::{MAX_CRASH_REPORT_LEN, MAX_CRASH_REPORTS};
use test_support::TempFolder;

#[test]
fn a_crash_report_is_a_file_named_for_the_program() {
    let folder = TempFolder::new("crash-dir");
    let crashes = CrashDir::new(folder.path().join("crashes"));

    crashes.write("device-app", "it broke\n").unwrap();

    let reports = crashes.reports();
    assert_eq!(reports.len(), 1);
    assert!(
        reports[0].name().starts_with("crash-") && reports[0].name().ends_with("-device-app.txt"),
        "{}",
        reports[0].name()
    );
    assert_eq!(reports[0].text(), "it broke\n");
}

#[test]
fn only_the_newest_few_are_kept() {
    let folder = TempFolder::new("crash-dir");
    let crashes = CrashDir::new(folder.path());

    for number in 0..MAX_CRASH_FILES + 4 {
        crashes
            .write("device-daemon", &format!("report {number}"))
            .unwrap();
    }

    let texts: Vec<String> = crashes
        .reports()
        .into_iter()
        .map(|report| report.text().to_owned())
        .collect();
    let expected: Vec<String> = (4..MAX_CRASH_FILES + 4)
        .map(|number| format!("report {number}"))
        .collect();
    assert_eq!(texts, expected, "the oldest are gone, the rest in order");
}

#[test]
fn two_crashes_in_the_same_second_do_not_overwrite_each_other() {
    let folder = TempFolder::new("crash-dir");
    let crashes = CrashDir::new(folder.path());

    let first = crashes.write("device-app", "first").unwrap();
    let second = crashes.write("device-app", "second").unwrap();

    assert_ne!(first, second);
    let texts: Vec<String> = crashes
        .reports()
        .into_iter()
        .map(|report| report.text().to_owned())
        .collect();
    assert_eq!(texts, ["first", "second"]);
}

#[test]
fn a_report_is_cut_to_the_size_the_protocol_carries() {
    let folder = TempFolder::new("crash-dir");
    let crashes = CrashDir::new(folder.path());

    crashes
        .write("device-app", &"b".repeat(MAX_CRASH_REPORT_LEN * 3))
        .unwrap();

    assert_eq!(crashes.reports()[0].text().len(), MAX_CRASH_REPORT_LEN);
}

#[test]
fn the_files_kept_are_the_files_the_protocol_carries() {
    assert_eq!(MAX_CRASH_FILES, MAX_CRASH_REPORTS);
}

#[test]
fn a_folder_that_is_not_there_has_no_reports() {
    let folder = TempFolder::new("crash-dir");

    assert!(
        CrashDir::new(folder.path().join("never-made"))
            .reports()
            .is_empty()
    );
}

#[test]
fn other_files_in_the_folder_are_left_alone() {
    let folder = TempFolder::new("crash-dir");
    std::fs::write(folder.path().join("notes.txt"), "mine").unwrap();
    let crashes = CrashDir::new(folder.path());

    for number in 0..MAX_CRASH_FILES + 2 {
        crashes.write("device-app", &format!("{number}")).unwrap();
    }

    assert_eq!(
        std::fs::read_to_string(folder.path().join("notes.txt")).unwrap(),
        "mine"
    );
    assert_eq!(crashes.reports().len(), MAX_CRASH_FILES);
}

#[test]
fn a_file_whose_name_a_crash_report_cannot_have_is_left_out() {
    let folder = TempFolder::new("crash-dir");
    let crashes = CrashDir::new(folder.path());
    crashes.write("device-app", "real").unwrap();
    // Looks like a crash report to the folder, but its name could not travel.
    std::fs::write(folder.path().join("crash-with a space.txt"), "stray").unwrap();

    let texts: Vec<String> = crashes
        .reports()
        .into_iter()
        .map(|report| report.text().to_owned())
        .collect();

    assert_eq!(texts, ["real"]);
}
