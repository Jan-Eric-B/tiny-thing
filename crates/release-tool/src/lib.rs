//! Cuts a release. See the `release-tool` binary for the commands.

mod cargo_toml;
mod changelog;
mod distro_conf;
mod release_assets;
mod updater_key;
mod version;

pub use cargo_toml::{set_workspace_version, workspace_repository, workspace_version};
pub use changelog::{Section, body, cut};
pub use distro_conf::{DISTRO_CONF_PATH, distro_version, set_distro_version};
pub use release_assets::{check_release_assets, release_assets};
pub use updater_key::{
    RELEASE_CONF_PATH, UPDATER_KEY_PATH, check_updater_key, check_updater_signature,
};
pub use version::{Date, Version};

/// Why a release command cannot go on. The message is what the command prints.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("`{0}` is not a version: expected X.Y.Z (digits only, no leading zeros, no suffix)")]
    BadVersion(String),
    #[error("`{0}` is not a release tag: expected vX.Y.Z")]
    BadTag(String),
    #[error("`{0}` is not a date: expected YYYY-MM-DD")]
    BadDate(String),
    #[error("the CHANGELOG has no `## [{0}]` section")]
    NoSection(String),
    #[error("the CHANGELOG's `## [{0}]` section is empty")]
    EmptySection(String),
    #[error("the CHANGELOG's Unreleased section is empty: nothing to release")]
    EmptyUnreleased,
    #[error("{version} is not newer than the latest release in the CHANGELOG, {latest}")]
    NotNewer { version: Version, latest: Version },
    #[error("the tag {tag} does not match the workspace version {workspace} in Cargo.toml")]
    TagMismatch { tag: String, workspace: Version },
    #[error("Cargo.toml has no `{0}` in its [workspace.package] table")]
    NoWorkspaceField(&'static str),
    #[error("the distro configuration has no `DISTRO_VERSION = \"X.Y.Z\"` line")]
    NoDistroVersion,
    #[error("the release configuration is not JSON: {0}")]
    BadReleaseConf(String),
    #[error("the release configuration has no `plugins.updater.pubkey`")]
    NoUpdaterKey,
    #[error(
        "the updater key in the release configuration is not the committed release key: put the content of the committed .pub file into `plugins.updater.pubkey`"
    )]
    UpdaterKeyMismatch,
    #[error("the Tray updater key file is not a `tauri signer generate` .pub file: {0}")]
    BadUpdaterKeyFile(String),
    #[error("the updater signature file is not a Tauri .sig file: {0}")]
    BadUpdaterSignatureFile(String),
    #[error(
        "the updater signature is made with another key than the committed Tray updater release key: the secret TAURI_SIGNING_PRIVATE_KEY is not its pair, and no installed Tray app would accept the update"
    )]
    UpdaterSignatureOtherKey,
    #[error(
        "the updater signature does not match the file: the file changed after it was signed, or the signature is damaged"
    )]
    UpdaterSignatureInvalid,
    #[error(
        "the updater signature is made for version {}, not {release}: the Tray app would refuse the update",
        signed.as_deref().unwrap_or("(none)")
    )]
    UpdaterSignatureVersion {
        signed: Option<String>,
        release: Version,
    },
    #[error("the release's asset list is not the JSON of `gh release view --json assets`: {0}")]
    BadAssetList(String),
    #[error("{}", assets_message(missing, unexpected))]
    ReleaseAssets {
        missing: Vec<String>,
        unexpected: Vec<String>,
    },
}

/// What is wrong with a release's assets, one kind per sentence.
fn assets_message(missing: &[String], unexpected: &[String]) -> String {
    let mut parts = Vec::new();
    if !missing.is_empty() {
        parts.push(format!(
            "missing or not fully uploaded: {}",
            missing.join(", ")
        ));
    }
    if !unexpected.is_empty() {
        parts.push(format!(
            "not expected (a misnamed upload?): {}",
            unexpected.join(", ")
        ));
    }
    format!("the release's assets are wrong; {}", parts.join("; "))
}

/// Checks that `tag` (`vX.Y.Z`) is the workspace version and that the
/// CHANGELOG has a non-empty section for it: what a release workflow checks
/// before it builds anything. Returns the version.
pub fn check_tag(tag: &str, cargo_toml: &str, changelog: &str) -> Result<Version, Error> {
    let version = Version::from_tag(tag)?;
    let workspace = workspace_version(cargo_toml)?;
    if version != workspace {
        return Err(Error::TagMismatch {
            tag: tag.to_owned(),
            workspace,
        });
    }
    body(changelog, Section::Release(version))?;
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOML: &str = "[workspace.package]
version = \"0.2.0\"
";
    const CHANGELOG: &str = "# Changelog

## [Unreleased]

## [0.2.0] - 2026-12-07

- Two.

## [0.1.0] - 2026-10-01

- One.
";

    #[test]
    fn the_tag_of_the_workspace_version_with_a_section_passes() {
        assert_eq!(
            check_tag("v0.2.0", TOML, CHANGELOG),
            Ok(Version {
                major: 0,
                minor: 2,
                patch: 0
            })
        );
    }

    #[test]
    fn a_tag_that_is_not_the_workspace_version_fails() {
        let error = check_tag("v0.1.0", TOML, CHANGELOG).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the tag v0.1.0 does not match the workspace version 0.2.0 in Cargo.toml"
        );
    }

    #[test]
    fn a_tag_that_is_not_a_version_tag_fails() {
        assert_eq!(
            check_tag("0.2.0", TOML, CHANGELOG),
            Err(Error::BadTag("0.2.0".to_owned()))
        );
    }

    #[test]
    fn a_tag_without_a_changelog_section_fails() {
        let changelog = CHANGELOG.replace(
            "## [0.2.0] - 2026-12-07

- Two.

",
            "",
        );
        assert_eq!(
            check_tag("v0.2.0", TOML, &changelog),
            Err(Error::NoSection("0.2.0".to_owned()))
        );
    }

    #[test]
    fn a_tag_with_an_empty_changelog_section_fails() {
        let changelog = CHANGELOG.replace(
            "- Two.

", "",
        );
        assert_eq!(
            check_tag("v0.2.0", TOML, &changelog),
            Err(Error::EmptySection("0.2.0".to_owned()))
        );
    }
}
