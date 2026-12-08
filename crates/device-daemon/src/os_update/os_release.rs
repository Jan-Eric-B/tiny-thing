//! The booted TinyThing OS, as its os-release file states it: its version
//! (`VERSION_ID`, the distro version the OS build sets) and whether it is a
//! dev or a release image (`VARIANT_ID`, which each image recipe writes).

use protocol::{ImageKind, SoftwareVersion};
use std::path::Path;

/// What the os-release file states about the booted TinyThing OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OsRelease {
    pub(crate) version: SoftwareVersion,
    pub(crate) image: ImageKind,
}

/// The os-release file at `path`; `None` (logged) when it cannot be read or
/// states no `VERSION_ID` of the form `major.minor.patch`. Blocks.
pub(crate) fn read(path: &Path) -> Option<OsRelease> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            tracing::error!(%error, path = %path.display(), "cannot read the OS version");
            return None;
        }
    };
    let Some(version) = version_in(&text) else {
        tracing::error!(path = %path.display(), "the os-release file states no VERSION_ID of the form major.minor.patch");
        return None;
    };
    let image = image_in(&text);
    if image == ImageKind::NotStated {
        tracing::warn!(path = %path.display(), "the os-release file states no VARIANT_ID of release or dev: the image kind is not stated");
    }
    Some(OsRelease { version, image })
}

/// The `VERSION_ID` in an os-release file's `text`, quoted or not.
fn version_in(text: &str) -> Option<SoftwareVersion> {
    value_in(text, "VERSION_ID")?.parse().ok()
}

/// The image kind `VARIANT_ID` in an os-release file's `text` names, quoted
/// or not: `release` or `dev`. Any other value, or none, states no kind: this
/// Device daemon has no code for a kind it does not know.
fn image_in(text: &str) -> ImageKind {
    match value_in(text, "VARIANT_ID") {
        Some("release") => ImageKind::Release,
        Some("dev") => ImageKind::Dev,
        _ => ImageKind::NotStated,
    }
}

/// The value of the first `key=` line in `text`, without its quotes.
fn value_in<'text>(text: &'text str, key: &str) -> Option<&'text str> {
    let value = text.lines().find_map(|line| {
        line.trim()
            .strip_prefix(key)
            .and_then(|rest| rest.strip_prefix('='))
    })?;
    Some(
        value
            .trim()
            .trim_matches(|quote| quote == '"' || quote == '\''),
    )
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
    fn the_variant_id_names_the_image_kind_quoted_or_not() {
        for (text, kind) in [
            (
                "VERSION_ID=0.2.1
VARIANT_ID=release
",
                ImageKind::Release,
            ),
            (
                "VARIANT_ID=dev
VERSION_ID=0.2.1
",
                ImageKind::Dev,
            ),
            (
                "VARIANT=\"Dev image\"
VARIANT_ID=\"dev\"
",
                ImageKind::Dev,
            ),
            ("VARIANT_ID='release'", ImageKind::Release),
        ] {
            assert_eq!(image_in(text), kind, "{text}");
        }
    }

    #[test]
    fn without_a_variant_id_it_knows_the_image_kind_does_not_say() {
        for text in [
            "ID=tinything
VERSION_ID=0.2.1
",
            "VARIANT_ID=
",
            "VARIANT_ID=Release
",
            "VARIANT_ID=devel
",
            "VARIANT=\"Dev image\"
",
            "",
        ] {
            assert_eq!(image_in(text), ImageKind::NotStated, "{text}");
        }
    }

    #[test]
    fn the_os_names_its_version_and_image_kind() {
        let folder = test_support::TempFolder::new("os-release");
        let path = folder.path().join("os-release");
        std::fs::write(
            &path,
            "ID=tinything
VERSION_ID=\"0.2.1\"
VARIANT_ID=dev
",
        )
        .unwrap();

        assert_eq!(
            read(&path),
            Some(OsRelease {
                version: VERSION,
                image: ImageKind::Dev,
            })
        );
    }

    #[test]
    fn a_missing_file_has_no_version() {
        let folder = test_support::TempFolder::new("os-release");

        assert_eq!(read(&folder.path().join("os-release")), None);
    }
}
