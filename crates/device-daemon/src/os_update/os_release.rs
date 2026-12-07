//! The booted TinyThing OS's version, as its os-release file states it
//! (`VERSION_ID`, the distro version the OS build sets).

use protocol::SoftwareVersion;
use std::path::Path;

/// The `VERSION_ID` of the os-release file at `path`; `None` (logged) when
/// it cannot be read or states no `major.minor.patch`. Blocks.
pub(crate) fn version(path: &Path) -> Option<SoftwareVersion> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            tracing::error!(%error, path = %path.display(), "cannot read the OS version");
            return None;
        }
    };
    let version = version_in(&text);
    if version.is_none() {
        tracing::error!(path = %path.display(), "the os-release file states no VERSION_ID of the form major.minor.patch");
    }
    version
}

/// The `VERSION_ID` in an os-release file's `text`, quoted or not.
fn version_in(text: &str) -> Option<SoftwareVersion> {
    let value = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("VERSION_ID="))?;
    value
        .trim()
        .trim_matches(|quote| quote == '"' || quote == '\'')
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const VERSION: SoftwareVersion = SoftwareVersion::new(0, 2, 1);

    #[test]
    fn the_version_id_is_read_quoted_or_not() {
        for text in [
            "ID=tinything\nVERSION_ID=0.2.1\n",
            "VERSION_ID=\"0.2.1\"\nNAME=\"TinyThing OS\"\n",
            "VERSION_ID='0.2.1'",
        ] {
            assert_eq!(version_in(text), Some(VERSION), "{text}");
        }
    }

    #[test]
    fn without_a_version_id_of_three_numbers_there_is_no_version() {
        for text in [
            "ID=tinything\n",
            "VERSION_ID=0.2\n",
            "VERSION_ID=0.2.1-dev\n",
            "",
        ] {
            assert_eq!(version_in(text), None, "{text}");
        }
    }

    #[test]
    fn a_missing_file_has_no_version() {
        let folder = test_support::TempFolder::new("os-release");

        assert_eq!(version(&folder.path().join("os-release")), None);
    }
}
