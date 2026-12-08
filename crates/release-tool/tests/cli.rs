//! The commands as a program: files in, files and output out, a clear message
//! and a non-zero exit when something is wrong.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use release_tool::{DISTRO_CONF_PATH, Date, RELEASE_CONF_PATH, UPDATER_KEY_PATH};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::SystemTime;
use tempfile::TempDir;

/// The distro configuration: the OS's version is written here too.
const DISTRO_CONF: &str =
    "DISTRO = \"tinything\"\nDISTRO_VERSION = \"0.1.0\"\nDISTRO_NAME = \"TinyThing OS\"\n";

const CARGO_TOML: &str = "[workspace]\nmembers = []\n\n[workspace.package]\nversion = \"0.1.0\"\nrepository = \"https://example.test/o/r\"\n";

const CHANGELOG: &str = "# Changelog\n\n## [Unreleased]\n\n### Added\n\n- A thing.\n\n[Unreleased]: https://example.test/o/r/commits/main\n";

/// A repository root with a Cargo.toml, a CHANGELOG.md and the distro
/// configuration.
fn root() -> TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("Cargo.toml"), CARGO_TOML).unwrap();
    fs::write(root.path().join("CHANGELOG.md"), CHANGELOG).unwrap();
    let conf = root.path().join(DISTRO_CONF_PATH);
    fs::create_dir_all(conf.parent().unwrap()).unwrap();
    fs::write(conf, DISTRO_CONF).unwrap();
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
fn cut_bumps_every_version_source_and_moves_unreleased_into_the_new_section() {
    let root = root();

    let output = run(root.path(), &["cut", "0.2.0", "--date", "2026-12-07"]);

    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        read(root.path(), "Cargo.toml"),
        CARGO_TOML.replace("0.1.0", "0.2.0")
    );
    // The OS version the Device reports follows the workspace version.
    assert_eq!(
        read(root.path(), DISTRO_CONF_PATH),
        DISTRO_CONF.replace("0.1.0", "0.2.0")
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

    let before = Date::from_system_time(SystemTime::now());
    let output = run(root.path(), &["cut", "0.2.0"]);
    let after = Date::from_system_time(SystemTime::now());

    assert!(output.status.success(), "{}", stderr(&output));
    let changelog = read(root.path(), "CHANGELOG.md");
    let heading = changelog
        .lines()
        .find(|line| line.starts_with("## [0.2.0] - "))
        .unwrap();
    let date: Date = heading
        .strip_prefix("## [0.2.0] - ")
        .unwrap()
        .parse()
        .unwrap();
    // Either side of midnight UTC, if the run straddled it.
    assert!(date == before || date == after, "{date}");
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
    let changelog = changelog.replacen("## [Unreleased]\n", "## [Unreleased]\n\n- Next.\n", 1);
    fs::write(root.path().join("CHANGELOG.md"), &changelog).unwrap();
    let manifest = read(root.path(), "Cargo.toml");
    let conf = read(root.path(), DISTRO_CONF_PATH);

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
    assert_eq!(read(root.path(), DISTRO_CONF_PATH), conf);
}

#[test]
fn a_cut_that_cannot_write_changes_no_file() {
    let root = root();
    // A folder where the CHANGELOG's temporary file should go: writing it
    // fails after the tool has prepared the other files.
    fs::create_dir(root.path().join("CHANGELOG.md.tmp")).unwrap();

    let output = run(root.path(), &["cut", "0.2.0", "--date", "2026-12-07"]);

    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("CHANGELOG.md.tmp"),
        "{}",
        stderr(&output)
    );
    assert_eq!(read(root.path(), "Cargo.toml"), CARGO_TOML);
    assert_eq!(read(root.path(), "CHANGELOG.md"), CHANGELOG);
    assert_eq!(read(root.path(), DISTRO_CONF_PATH), DISTRO_CONF);
    // No temporary file is left behind.
    assert!(!root.path().join("Cargo.toml.tmp").exists());
    assert!(
        !root
            .path()
            .join(DISTRO_CONF_PATH)
            .with_extension("conf.tmp")
            .exists()
    );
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

#[test]
fn notes_takes_a_version_or_unreleased_but_not_both() {
    let root = root();

    assert!(
        !run(root.path(), &["notes", "0.1.0", "--unreleased"])
            .status
            .success()
    );
}

/// Writes `text` to `root/path`, folders included.
fn write(root: &Path, path: &str, text: &str) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

fn release_conf(pubkey: &str) -> String {
    format!("{{ \"plugins\": {{ \"updater\": {{ \"pubkey\": \"{pubkey}\" }} }} }}")
}

#[test]
fn check_updater_key_passes_when_the_release_configuration_has_the_committed_key() {
    let root = root();
    write(
        root.path(),
        RELEASE_CONF_PATH,
        &release_conf("UkVMRUFTRQ=="),
    );
    write(root.path(), UPDATER_KEY_PATH, "UkVMRUFTRQ==");

    let output = run(root.path(), &["check-updater-key"]);

    assert!(output.status.success(), "{}", stderr(&output));
}

#[test]
fn check_updater_key_fails_while_no_release_key_is_committed() {
    let root = root();
    write(
        root.path(),
        RELEASE_CONF_PATH,
        &release_conf("VEhST1dBV0FZ"),
    );

    let output = run(root.path(), &["check-updater-key"]);

    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("tray-updater.pub"),
        "{}",
        stderr(&output)
    );
}

/// Runs the command with `input` on its standard input.
fn run_with_input(root: &Path, args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_release-tool"))
        .arg("--root")
        .arg(root)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

/// `gh release view <tag> --json assets` of a release with these assets.
fn gh_assets(names: &[&str]) -> String {
    let assets: Vec<String> = names
        .iter()
        .map(|name| format!("{{\"name\":\"{name}\",\"size\":10,\"state\":\"uploaded\"}}"))
        .collect();
    format!("{{\"assets\":[{}]}}", assets.join(","))
}

#[test]
fn check_release_assets_reads_the_asset_list_of_gh_and_passes_a_complete_release() {
    let root = root();
    let list = gh_assets(&[
        "TinyThing_0.1.0_x64-setup.exe",
        "TinyThing_0.1.0_x64-setup.exe.sig",
        "latest.json",
        "tinything-os-0.1.0-flashthing.zip",
    ]);

    let output = run_with_input(root.path(), &["check-release-assets", "v0.1.0"], &list);

    assert!(output.status.success(), "{}", stderr(&output));
}

#[test]
fn check_release_assets_fails_for_a_release_without_the_image_and_names_it() {
    let root = root();
    let list = gh_assets(&[
        "TinyThing_0.1.0_x64-setup.exe",
        "TinyThing_0.1.0_x64-setup.exe.sig",
        "latest.json",
    ]);

    let output = run_with_input(root.path(), &["check-release-assets", "v0.1.0"], &list);

    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("tinything-os-0.1.0-flashthing.zip"),
        "{}",
        stderr(&output)
    );
}

#[path = "fixtures/throwaway_updater_keys.rs"]
mod throwaway_updater_keys;
use throwaway_updater_keys::{KEY_A_PUB, KEY_B_PUB, PAYLOAD, PAYLOAD_SIG_A_0_1_0};

/// A root whose committed updater key is `pub_file`, with the signed file
/// `setup.exe` and its `setup.exe.sig`.
fn signed_root(pub_file: &str) -> TempDir {
    let root = root();
    write(root.path(), UPDATER_KEY_PATH, pub_file);
    fs::write(root.path().join("setup.exe"), PAYLOAD).unwrap();
    write(root.path(), "setup.exe.sig", PAYLOAD_SIG_A_0_1_0);
    root
}

fn check_signature(root: &Path, extra: &[&str]) -> Output {
    let file = root.join("setup.exe");
    let sig = root.join("setup.exe.sig");
    let mut args = vec!["check-updater-signature"];
    args.extend_from_slice(extra);
    args.extend([file.to_str().unwrap(), sig.to_str().unwrap()]);
    run(root, &args)
}

#[test]
fn check_updater_signature_passes_for_a_file_signed_with_the_committed_key() {
    let root = signed_root(KEY_A_PUB);

    let output = check_signature(root.path(), &["--version", "0.1.0"]);

    assert!(output.status.success(), "{}", stderr(&output));
}

#[test]
fn check_updater_signature_fails_for_a_file_signed_with_another_key() {
    let root = signed_root(KEY_B_PUB);

    let output = check_signature(root.path(), &[]);

    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("TAURI_SIGNING_PRIVATE_KEY is not its pair"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn check_updater_signature_fails_for_a_file_signed_for_another_version() {
    let root = signed_root(KEY_A_PUB);

    let output = check_signature(root.path(), &["--version", "0.2.0"]);

    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("made for version 0.1.0, not 0.2.0"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn check_updater_signature_fails_while_no_release_key_is_committed() {
    let root = signed_root(KEY_A_PUB);
    fs::remove_file(root.path().join(UPDATER_KEY_PATH)).unwrap();

    let output = check_signature(root.path(), &[]);

    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("tray-updater.pub"),
        "{}",
        stderr(&output)
    );
}
