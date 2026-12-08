//! The Tray app updater's public key: the one the release configuration
//! (`crates/tray-app/tauri.release.conf.json`, `plugins.updater.pubkey`)
//! builds into the Tray app must be the committed release key
//! (`keys/release/tray-updater.pub`), so a release cannot ship a throwaway
//! key whose secret half is lost.

use crate::Error;

/// Where the release configuration is, from the repository root.
pub const RELEASE_CONF_PATH: &str = "crates/tray-app/tauri.release.conf.json";

/// Where the committed public half of the Tray updater release key is, from
/// the repository root.
pub const UPDATER_KEY_PATH: &str = "keys/release/tray-updater.pub";

/// Checks that the updater key of `release_conf` (the release configuration's
/// JSON) is the key in `pub_file` (the `.pub` file `tauri signer generate`
/// wrote, whose whole content is the key; white space around it is ignored).
pub fn check_updater_key(release_conf: &str, pub_file: &str) -> Result<(), Error> {
    let conf: serde_json::Value = serde_json::from_str(release_conf)
        .map_err(|error| Error::BadReleaseConf(error.to_string()))?;
    let configured = conf["plugins"]["updater"]["pubkey"]
        .as_str()
        .ok_or(Error::NoUpdaterKey)?;
    if configured.trim() == pub_file.trim() {
        Ok(())
    } else {
        Err(Error::UpdaterKeyMismatch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEFCQ0QK";

    fn release_conf(pubkey: &str) -> String {
        format!(
            r#"{{
  "bundle": {{ "active": true }},
  "plugins": {{
    "updater": {{
      "endpoints": ["https://example.test/latest.json"],
      "pubkey": "{pubkey}"
    }}
  }}
}}"#
        )
    }

    #[test]
    fn the_committed_key_with_its_line_end_passes() {
        assert_eq!(
            check_updater_key(&release_conf(KEY), &format!("{KEY}\n")),
            Ok(())
        );
    }

    #[test]
    fn another_key_fails() {
        let throwaway = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDgwMjQK";
        assert_eq!(
            check_updater_key(&release_conf(throwaway), KEY),
            Err(Error::UpdaterKeyMismatch)
        );
    }

    #[test]
    fn a_release_configuration_without_an_updater_key_fails() {
        assert_eq!(
            check_updater_key(r#"{ "plugins": { "updater": {} } }"#, KEY),
            Err(Error::NoUpdaterKey)
        );
    }

    #[test]
    fn a_release_configuration_that_is_not_json_fails() {
        assert!(matches!(
            check_updater_key("{ not json", KEY),
            Err(Error::BadReleaseConf(_))
        ));
    }
}
