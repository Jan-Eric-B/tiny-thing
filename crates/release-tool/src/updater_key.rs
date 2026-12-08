//! The Tray app updater's public key: the one the release configuration
//! (`crates/tray-app/tauri.release.conf.json`, `plugins.updater.pubkey`)
//! builds into the Tray app must be the committed release key
//! (`keys/release/tray-updater.pub`), so a release cannot ship a throwaway
//! key whose secret half is lost. And what is signed for the updater must be
//! signed with that key's secret half, or no installed Tray app accepts it.

use crate::{Error, Version};
use base64::Engine;
use minisign_verify::{PublicKey, Signature};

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

/// Checks that `sig_file` (a `.sig` file of `tauri signer sign` or `tauri
/// build`) is a signature of `file` made with the secret half of the key in
/// `pub_file` (a `.pub` file of `tauri signer generate`), as the Tray app's
/// updater checks a download. With `version`, the signature must also be made
/// for that app version (the `version:` its trusted comment carries, which
/// `tauri build` and `tauri signer sign --app-version` write): the Tray app
/// requires it (`requireSignedVersion`).
pub fn check_updater_signature(
    pub_file: &str,
    file: &[u8],
    sig_file: &str,
    version: Option<Version>,
) -> Result<(), Error> {
    let key = unwrap(pub_file)
        .and_then(|text| PublicKey::decode(&text).map_err(|error| error.to_string()))
        .map_err(Error::BadUpdaterKeyFile)?;
    let signature = unwrap(sig_file)
        .and_then(|text| Signature::decode(&text).map_err(|error| error.to_string()))
        .map_err(Error::BadUpdaterSignatureFile)?;
    // Legacy signatures allowed, as tauri-plugin-updater allows them.
    key.verify(file, &signature, true)
        .map_err(|error| match error {
            minisign_verify::Error::UnexpectedKeyId => Error::UpdaterSignatureOtherKey,
            _ => Error::UpdaterSignatureInvalid,
        })?;
    match version {
        None => Ok(()),
        Some(release) => {
            // tauri-plugin-updater reads it the same way, after the check
            // above has proven the trusted comment authentic.
            let signed = signature
                .trusted_comment()
                .split('\t')
                .find_map(|field| field.strip_prefix("version:"));
            if signed.and_then(|signed| signed.parse().ok()) == Some(release) {
                Ok(())
            } else {
                Err(Error::UpdaterSignatureVersion {
                    signed: signed.map(str::to_owned),
                    release,
                })
            }
        }
    }
}

/// The minisign text inside a Tauri updater key or signature file: Tauri
/// wraps it in one more layer of base64.
fn unwrap(file: &str) -> Result<String, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(file.trim())
        .map_err(|error| format!("not base64: {error}"))?;
    String::from_utf8(bytes).map_err(|_| "not UTF-8 text inside its base64".to_owned())
}

#[cfg(test)]
#[path = "../tests/fixtures/throwaway_updater_keys.rs"]
mod throwaway_updater_keys;

#[cfg(test)]
mod tests {
    use super::throwaway_updater_keys::*;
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

    #[test]
    fn a_file_signed_with_the_committed_key_passes() {
        assert_eq!(
            check_updater_signature(KEY_A_PUB, PAYLOAD, PAYLOAD_SIG_A_0_1_0, None),
            Ok(())
        );
    }

    // What the release workflow is for: TAURI_SIGNING_PRIVATE_KEY is not the
    // pair of the committed key, which the Tauri CLI only warns about.
    #[test]
    fn a_file_signed_with_another_key_fails() {
        assert_eq!(
            check_updater_signature(KEY_B_PUB, PAYLOAD, PAYLOAD_SIG_A_0_1_0, None),
            Err(Error::UpdaterSignatureOtherKey)
        );
    }

    #[test]
    fn a_file_changed_after_signing_fails() {
        let changed = [PAYLOAD, b"!"].concat();
        assert_eq!(
            check_updater_signature(KEY_A_PUB, &changed, PAYLOAD_SIG_A_0_1_0, None),
            Err(Error::UpdaterSignatureInvalid)
        );
    }

    #[test]
    fn a_key_file_that_is_not_a_tauri_public_key_fails() {
        assert!(matches!(
            check_updater_signature("not base64", PAYLOAD, PAYLOAD_SIG_A_0_1_0, None),
            Err(Error::BadUpdaterKeyFile(_))
        ));
    }

    #[test]
    fn a_signature_file_that_is_not_a_tauri_signature_fails() {
        // A key file where a signature file belongs: base64 minisign text,
        // but not a signature.
        assert!(matches!(
            check_updater_signature(KEY_A_PUB, PAYLOAD, KEY_A_PUB, None),
            Err(Error::BadUpdaterSignatureFile(_))
        ));
    }

    // The Tray app requires the signed version (`requireSignedVersion`) and
    // compares it with the version latest.json announces.
    #[test]
    fn a_file_signed_for_the_release_version_passes() {
        assert_eq!(
            check_updater_signature(
                KEY_A_PUB,
                PAYLOAD,
                PAYLOAD_SIG_A_0_1_0,
                Some("0.1.0".parse().unwrap())
            ),
            Ok(())
        );
    }

    #[test]
    fn a_file_signed_for_another_version_fails() {
        assert_eq!(
            check_updater_signature(
                KEY_A_PUB,
                PAYLOAD,
                PAYLOAD_SIG_A_0_1_0,
                Some("0.2.0".parse().unwrap())
            ),
            Err(Error::UpdaterSignatureVersion {
                signed: Some("0.1.0".to_owned()),
                release: "0.2.0".parse().unwrap()
            })
        );
    }

    #[test]
    fn a_file_signed_without_a_version_fails_when_a_version_is_asked_for() {
        assert_eq!(
            check_updater_signature(
                KEY_A_PUB,
                PAYLOAD,
                PAYLOAD_SIG_A_UNVERSIONED,
                Some("0.1.0".parse().unwrap())
            ),
            Err(Error::UpdaterSignatureVersion {
                signed: None,
                release: "0.1.0".parse().unwrap()
            })
        );
    }
}
