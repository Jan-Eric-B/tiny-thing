//! The commands as a program: files in, files and output out, a clear message
//! and a non-zero exit when something is wrong.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

const CARGO_TOML: &str = "[workspace]\nmembers = []\n\n[workspace.package]\nversion = \"0.1.0\"\nrepository = \"https://example.test/o/r\"\n";

const CHANGELOG: &str = "# Changelog\n\n## [Unreleased]\n\n### Added\n\n- A thing.\n\n[Unreleased]: https://example.test/o/r/commits/main\n";

/// A repository root with a Cargo.toml and a CHANGELOG.md.
fn root() -> TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("Cargo.toml"), CARGO_TOML).unwrap();
    fs::write(root.path().join("CHANGELOG.md"), CHANGELOG).unwrap();
    root
}

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_release-tool"))
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

fn read(root: &Path, name: &str) -> String {
    fs::read_to_string(root.join(name)).unwrap()
}

#[test]
fn cut_bumps_the_version_and_moves_unreleased_into_the_new_section() {
    let root = root();

    let output = run(root.path(), &["cut", "0.2.0", "--date", "2026-12-07"]);

    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        read(root.path(), "Cargo.toml"),
        CARGO_TOML.replace("0.1.0", "0.2.0")
    );
    assert_eq!(
        read(root.path(), "CHANGELOG.md"),
        "# Changelog\n\n## [Unreleased]\n\n## [0.2.0] - 2026-12-07\n\n### Added\n\n- A thing.\n\n[Unreleased]: https://example.test/o/r/compare/v0.2.0...HEAD\n[0.2.0]: https://example.test/o/r/releases/tag/v0.2.0\n"
    );
    assert!(
        stdout(&output).contains("cargo update -w"),
        "the output reminds of Cargo.lock: {}",
        stdout(&output)
    );
}

#[test]
fn cut_without_a_date_uses_today() {
    let root = root();

    let output = run(root.path(), &["cut", "0.2.0"]);

    assert!(output.status.success(), "{}", stderr(&output));
    let changelog = read(root.path(), "CHANGELOG.md");
    let heading = changelog
        .lines()
        .find(|line| line.starts_with("## [0.2.0] - "))
        .unwrap();
    let date = heading.strip_prefix("## [0.2.0] - ").unwrap();
    assert!(date.parse::<DateShape>().is_ok(), "{date:?}");
}

/// Only checks that a text looks like `YYYY-MM-DD` (the tool's own parser is
/// tested in the library).
struct DateShape;

impl std::str::FromStr for DateShape {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let bytes = text.as_bytes();
        let shaped = bytes.len() == 10
            && bytes.iter().enumerate().all(|(at, byte)| {
                if at == 4 || at == 7 {
                    *byte == b'-'
                } else {
                    byte.is_ascii_digit()
                }
            });
        if shaped { Ok(Self) } else { Err(()) }
    }
}

#[test]
fn a_failed_cut_changes_no_file() {
    let root = root();
    assert!(
        run(root.path(), &["cut", "0.2.0", "--date", "2026-12-07"])
            .status
            .success()
    );
    let changelog = read(root.path(), "CHANGELOG.md");
    let changelog = changelog.replacen(
        "## [Unreleased]
",
        "## [Unreleased]

- Next.
",
        1,
    );
    fs::write(root.path().join("CHANGELOG.md"), &changelog).unwrap();
    let manifest = read(root.path(), "Cargo.toml");

    let output = run(root.path(), &["cut", "0.1.5", "--date", "2026-12-08"]);

    assert!(!output.status.success());
    assert!(
        stderr(&output)
            .contains("0.1.5 is not newer than the latest release in the CHANGELOG, 0.2.0"),
        "{}",
        stderr(&output)
    );
    assert_eq!(read(root.path(), "Cargo.toml"), manifest);
    assert_eq!(read(root.path(), "CHANGELOG.md"), changelog);
}

#[test]
fn cut_with_a_bad_date_fails() {
    let root = root();

    let output = run(root.path(), &["cut", "0.2.0", "--date", "2026-02-30"]);

    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("2026-02-30"),
        "{}",
        stderr(&output)
    );
    assert_eq!(read(root.path(), "CHANGELOG.md"), CHANGELOG);
}

#[test]
fn notes_prints_the_body_of_a_version_and_of_unreleased() {
    let root = root();
    assert!(
        run(root.path(), &["cut", "0.2.0", "--date", "2026-12-07"])
            .status
            .success()
    );
    let changelog = read(root.path(), "CHANGELOG.md");
    fs::write(
        root.path().join("CHANGELOG.md"),
        changelog.replacen("## [Unreleased]\n", "## [Unreleased]\n\n- Next.\n", 1),
    )
    .unwrap();

    let released = run(root.path(), &["notes", "0.2.0"]);
    let unreleased = run(root.path(), &["notes", "--unreleased"]);

    assert_eq!(stdout(&released), "### Added\n\n- A thing.\n");
    assert_eq!(stdout(&unreleased), "- Next.\n");
}

#[test]
fn notes_of_a_missing_version_fails_with_a_message() {
    let root = root();

    let output = run(root.path(), &["notes", "0.9.0"]);

    assert!(!output.status.success());
    assert_eq!(stdout(&output), "");
    assert!(
        stderr(&output).contains("no `## [0.9.0]` section"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn notes_needs_a_version_or_unreleased() {
    let root = root();

    assert!(!run(root.path(), &["notes"]).status.success());
}

#[test]
fn check_tag_passes_for_the_workspace_version_with_a_section() {
    let root = root();
    assert!(
        run(root.path(), &["cut", "0.2.0", "--date", "2026-12-07"])
            .status
            .success()
    );

    let output = run(root.path(), &["check-tag", "v0.2.0"]);

    assert!(output.status.success(), "{}", stderr(&output));
}

#[test]
fn check_tag_fails_for_a_tag_that_is_not_the_workspace_version() {
    let root = root();

    let output = run(root.path(), &["check-tag", "v0.2.0"]);

    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("does not match the workspace version 0.1.0"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn check_tag_fails_when_the_changelog_has_no_section() {
    let root = root();

    let output = run(root.path(), &["check-tag", "v0.1.0"]);

    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("no `## [0.1.0]` section"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_missing_file_is_named_in_the_message() {
    let root = root();
    fs::remove_file(root.path().join("CHANGELOG.md")).unwrap();

    let output = run(root.path(), &["notes", "--unreleased"]);

    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("CHANGELOG.md"),
        "{}",
        stderr(&output)
    );
}
