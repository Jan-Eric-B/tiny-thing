//! The TinyThing OS package the Tray app sends to the Device when the Device
//! runs an older TinyThing OS (an OS update, ticket 14), and where it is
//! found. Until the Tray app's installer bundles and signs it (ticket 16), it
//! is a file: `--os-package <path>`, else [`DEFAULT_FILE_NAME`] next to the
//! executable.

use std::io;
use std::path::{Path, PathBuf};
use tray_core::os_update::{BundledOs, BundledOsError, OsOrigin};

/// The file name of the package next to the executable, when `--os-package`
/// is not given: what `release-tool` is asked to write for a Tray app that
/// bundles its TinyThing OS.
pub const DEFAULT_FILE_NAME: &str = "tinything-os.ttos";

/// Where the package is looked for and how it came to the Tray app: `given`
/// (`--os-package`, [`OsOrigin::Explicit`]), else [`DEFAULT_FILE_NAME`] in the
/// folder of `executable` ([`OsOrigin::Bundled`]). `None` when neither says
/// (no option, and the executable is unknown).
pub fn path(given: Option<&Path>, executable: Option<&Path>) -> Option<(PathBuf, OsOrigin)> {
    match given {
        Some(given) => Some((given.to_path_buf(), OsOrigin::Explicit)),
        None => executable
            .and_then(Path::parent)
            .map(|folder| (folder.join(DEFAULT_FILE_NAME), OsOrigin::Bundled)),
    }
}

/// The package in the file at `path`: `Ok(None)` when there is no such file,
/// an error for one that cannot be read or is not an OS package.
pub fn read(path: &Path, origin: OsOrigin) -> Result<Option<BundledOs>, BundledOsError> {
    match BundledOs::read(path, origin) {
        Ok(bundled) => Ok(Some(bundled)),
        Err(error) if is_missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_missing(error: &BundledOsError) -> bool {
    matches!(
        error,
        BundledOsError::Read(os_package::PackageError::Io(io))
            if io.kind() == io::ErrorKind::NotFound
    )
}

/// The package to bundle, found at `found` ([`path`]), or `None` and then no
/// OS update is ever sent. Says so in the log, once: this runs once, at
/// start.
pub fn load(found: Option<(PathBuf, OsOrigin)>) -> Option<BundledOs> {
    let Some((path, origin)) = found else {
        tracing::warn!("no TinyThing OS package to bundle; OS updates are off");
        return None;
    };
    match read(&path, origin) {
        Ok(Some(bundled)) => {
            let identity = bundled.identity();
            tracing::info!(
                path = %path.display(),
                ?origin,
                version = %identity.version,
                sha256 = %identity.sha256,
                "TinyThing OS package bundled"
            );
            Some(bundled)
        }
        Ok(None) => {
            tracing::warn!(path = %path.display(), "no TinyThing OS package there; OS updates are off");
            None
        }
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "cannot use the TinyThing OS package; OS updates are off");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use os_package::SigningKey;
    use protocol::SoftwareVersion;
    use test_support::TempFolder;

    #[test]
    fn the_package_is_by_default_the_file_next_to_the_executable() {
        assert_eq!(
            path(
                None,
                Some(Path::new("C:/Program Files/TinyThing/tray-app.exe"))
            ),
            Some((
                PathBuf::from("C:/Program Files/TinyThing").join("tinything-os.ttos"),
                OsOrigin::Bundled
            ))
        );
    }

    #[test]
    fn a_given_path_wins_over_the_default_and_is_explicit() {
        assert_eq!(
            path(
                Some(Path::new("D:/builds/my-os.ttos")),
                Some(Path::new("C:/TinyThing/tray-app.exe"))
            ),
            Some((PathBuf::from("D:/builds/my-os.ttos"), OsOrigin::Explicit))
        );
    }

    #[test]
    fn without_an_option_or_an_executable_there_is_no_path() {
        assert_eq!(path(None, None), None);
        assert!(load(None).is_none());
    }

    fn write_package(file: &Path) {
        let boot: Vec<u8> = (0..4_000).map(|i| (i % 249) as u8 + 1).collect();
        let root: Vec<u8> = (0..9_000).map(|i| (i % 241) as u8).collect();
        let package = os_package::build(
            SoftwareVersion::new(0, 3, 0),
            &boot,
            &root,
            &SigningKey::from_bytes(&[7; 32]),
        )
        .unwrap();
        package
            .write_to(&mut std::fs::File::create(file).unwrap())
            .unwrap();
    }

    #[test]
    fn a_package_file_is_read_with_the_origin_it_came_by() {
        let folder = TempFolder::new("bundled-os-read");
        let file = folder.path().join(DEFAULT_FILE_NAME);
        write_package(&file);

        let bundled = read(&file, OsOrigin::Explicit).unwrap().expect("a package");

        assert_eq!(bundled.identity().version.to_string(), "0.3.0");
        assert_eq!(bundled.origin(), OsOrigin::Explicit);
        let loaded = load(Some((file, OsOrigin::Bundled))).expect("a package");
        assert_eq!(loaded.origin(), OsOrigin::Bundled);
    }

    #[test]
    fn no_file_is_no_package_and_not_an_error() {
        let folder = TempFolder::new("bundled-os-missing");
        let file = folder.path().join(DEFAULT_FILE_NAME);
        assert!(read(&file, OsOrigin::Bundled).unwrap().is_none());
        assert!(load(Some((file, OsOrigin::Bundled))).is_none());
    }

    #[test]
    fn a_file_that_is_not_a_package_is_an_error() {
        let folder = TempFolder::new("bundled-os-garbage");
        let file = folder.path().join(DEFAULT_FILE_NAME);
        std::fs::write(&file, b"not a package at all").unwrap();

        assert!(read(&file, OsOrigin::Bundled).is_err());
        assert!(load(Some((file, OsOrigin::Bundled))).is_none());
    }

    #[test]
    fn a_package_file_cut_short_is_an_error_and_is_not_bundled() {
        let folder = TempFolder::new("bundled-os-cut");
        let file = folder.path().join(DEFAULT_FILE_NAME);
        write_package(&file);
        let mut bytes = std::fs::read(&file).unwrap();
        bytes.truncate(bytes.len() - 1);
        std::fs::write(&file, bytes).unwrap();

        assert!(read(&file, OsOrigin::Bundled).is_err());
        assert!(load(Some((file, OsOrigin::Bundled))).is_none());
    }
}
