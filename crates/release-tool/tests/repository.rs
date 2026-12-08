//! The repository's own files, read as a release reads them: they must stay
//! what the release commands expect between releases.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use release_tool::{RELEASE_CONF_PATH, Section, Version, body, release_assets};
use std::path::Path;

fn read_from_repository(relative: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The release workflow takes a version's release notes from the CHANGELOG
/// (`release-tool notes`); this keeps it readable between releases.
#[test]
fn the_changelog_parses() {
    let changelog = read_from_repository("CHANGELOG.md");
    body(&changelog, Section::Unreleased).unwrap();
}

/// `tauri-action` names the installer and its signature after the product
/// name, the version and the bundle target; `check-release-assets` expects
/// those names.
#[test]
fn the_installer_names_follow_the_tauri_configuration() {
    let conf: serde_json::Value =
        serde_json::from_str(&read_from_repository("crates/tray-app/tauri.conf.json")).unwrap();
    let release: serde_json::Value =
        serde_json::from_str(&read_from_repository(RELEASE_CONF_PATH)).unwrap();
    assert_eq!(conf["productName"], "TinyThing");
    assert_eq!(release["bundle"]["targets"], serde_json::json!(["nsis"]));
    let version: Version = env!("CARGO_PKG_VERSION").parse().unwrap();
    let [installer, signature, ..] = release_assets(version);
    assert_eq!(installer, format!("TinyThing_{version}_x64-setup.exe"));
    assert_eq!(signature, format!("{installer}.sig"));
}
