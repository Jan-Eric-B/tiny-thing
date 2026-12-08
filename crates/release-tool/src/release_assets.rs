//! The assets a release must have before it is published: what the release
//! workflow uploads (the installer, its updater signature and the updater
//! manifest) and what the maintainer uploads by hand (the TinyThing OS image
//! the Flash guidance downloads). A draft without one of them would break the
//! Tray app's update or every new user's first Flash once it is published.

use crate::{Error, Version};

/// The names of the assets of the release of `version`. They must stay what
/// the release workflow makes (`tauri-action`: the product name, the version,
/// the NSIS installer) and what the Flash guidance downloads
/// (`crates/tray-app/src/guidance_words.rs`, `IMAGE_ZIP`).
pub fn release_assets(version: Version) -> [String; 4] {
    [
        format!("TinyThing_{version}_x64-setup.exe"),
        format!("TinyThing_{version}_x64-setup.exe.sig"),
        "latest.json".to_owned(),
        format!("tinything-os-{version}-flashthing.zip"),
    ]
}

/// Checks the assets of a release, given as the JSON of `gh release view
/// <tag> --json assets`: every asset of [`release_assets`] must be there, fully
/// uploaded, and nothing else.
pub fn check_release_assets(gh_json: &str, version: Version) -> Result<(), Error> {
    let json: serde_json::Value =
        serde_json::from_str(gh_json).map_err(|error| Error::BadAssetList(error.to_string()))?;
    let assets = json["assets"]
        .as_array()
        .ok_or_else(|| Error::BadAssetList("no `assets` list".to_owned()))?;
    let names: Vec<&str> = assets
        .iter()
        .filter_map(|asset| asset["name"].as_str())
        .collect();
    // An upload that broke off stays listed in another state, or empty.
    let finished: Vec<&str> = assets
        .iter()
        .filter(|asset| asset["state"] == "uploaded" && asset["size"].as_u64() > Some(0))
        .filter_map(|asset| asset["name"].as_str())
        .collect();
    let expected = release_assets(version);
    let missing: Vec<String> = expected
        .iter()
        .filter(|expected| !finished.contains(&expected.as_str()))
        .cloned()
        .collect();
    let unexpected: Vec<String> = names
        .iter()
        .filter(|name| !expected.iter().any(|expected| expected == *name))
        .map(|name| (*name).to_owned())
        .collect();
    if missing.is_empty() && unexpected.is_empty() {
        Ok(())
    } else {
        Err(Error::ReleaseAssets {
            missing,
            unexpected,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Version;

    const VERSION: Version = Version {
        major: 0,
        minor: 2,
        patch: 0,
    };

    /// `gh release view <tag> --json assets` with one finished asset per name.
    fn gh_json(names: &[&str]) -> String {
        let assets: Vec<String> = names
            .iter()
            .map(|name| format!("{{\"name\":\"{name}\",\"size\":10,\"state\":\"uploaded\"}}"))
            .collect();
        format!("{{\"assets\":[{}]}}", assets.join(","))
    }

    #[test]
    fn a_release_with_the_installer_its_signature_the_manifest_and_the_image_passes() {
        let json = gh_json(&[
            "TinyThing_0.2.0_x64-setup.exe",
            "TinyThing_0.2.0_x64-setup.exe.sig",
            "latest.json",
            "tinything-os-0.2.0-flashthing.zip",
        ]);
        assert_eq!(check_release_assets(&json, VERSION), Ok(()));
    }

    #[test]
    fn a_draft_without_the_os_image_fails_and_names_it() {
        let json = gh_json(&[
            "TinyThing_0.2.0_x64-setup.exe",
            "TinyThing_0.2.0_x64-setup.exe.sig",
            "latest.json",
        ]);
        let error = check_release_assets(&json, VERSION).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the release's assets are wrong; missing or not fully uploaded: tinything-os-0.2.0-flashthing.zip"
        );
    }

    #[test]
    fn the_os_build_s_own_file_name_is_not_taken_for_the_image() {
        let json = gh_json(&[
            "TinyThing_0.2.0_x64-setup.exe",
            "TinyThing_0.2.0_x64-setup.exe.sig",
            "latest.json",
            "tinything-release-image-superbird-flashthing.zip",
        ]);
        assert_eq!(
            check_release_assets(&json, VERSION),
            Err(Error::ReleaseAssets {
                missing: vec!["tinything-os-0.2.0-flashthing.zip".to_owned()],
                unexpected: vec!["tinything-release-image-superbird-flashthing.zip".to_owned()],
            })
        );
    }

    #[test]
    fn an_upload_that_did_not_finish_counts_as_missing() {
        let json = gh_json(&[
            "TinyThing_0.2.0_x64-setup.exe",
            "TinyThing_0.2.0_x64-setup.exe.sig",
            "latest.json",
            "tinything-os-0.2.0-flashthing.zip",
        ])
        .replace(
            "\"name\":\"tinything-os-0.2.0-flashthing.zip\",\"size\":10,\"state\":\"uploaded\"",
            "\"name\":\"tinything-os-0.2.0-flashthing.zip\",\"size\":0,\"state\":\"open\"",
        );
        assert_eq!(
            check_release_assets(&json, VERSION),
            Err(Error::ReleaseAssets {
                missing: vec!["tinything-os-0.2.0-flashthing.zip".to_owned()],
                unexpected: Vec::new(),
            })
        );
    }

    #[test]
    fn a_list_that_is_not_the_json_of_gh_fails() {
        assert!(matches!(
            check_release_assets("[]", VERSION),
            Err(Error::BadAssetList(_))
        ));
        assert!(matches!(
            check_release_assets("no json", VERSION),
            Err(Error::BadAssetList(_))
        ));
    }
}
