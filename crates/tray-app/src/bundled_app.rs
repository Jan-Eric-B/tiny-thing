//! The Device app package the Tray app sends to the Device when the Device
//! runs another Device app (an App update, ADR-0009), and where it is found.
//! Until the Tray app's installer bundles and signs it (ticket 16), it is a
//! file: `--device-app-package <path>`, else [`DEFAULT_FILE_NAME`] next to the
//! executable.

use std::io;
use std::path::{Path, PathBuf};
use tray_core::app_update::{BundledApp, BundledAppError};

/// The file name of the package next to the executable, when
/// `--device-app-package` is not given: what `app-package pack` is asked to
/// write for a Tray app that bundles its Device app.
pub const DEFAULT_FILE_NAME: &str = "device-app.ttapp";

/// Where the package is looked for: `given` (`--device-app-package`), else
/// [`DEFAULT_FILE_NAME`] in the folder of `executable`. `None` when neither
/// says (no option, and the executable is unknown).
pub fn path(given: Option<&Path>, executable: Option<&Path>) -> Option<PathBuf> {
    given.map(Path::to_path_buf).or_else(|| {
        executable
            .and_then(Path::parent)
            .map(|folder| folder.join(DEFAULT_FILE_NAME))
    })
}

/// The package in the file at `path`: `Ok(None)` when there is no such file,
/// an error for one that cannot be read or is not a Device app package.
pub fn read(path: &Path) -> Result<Option<BundledApp>, BundledAppError> {
    match BundledApp::read(path) {
        Ok(bundled) => Ok(Some(bundled)),
        Err(error) if is_missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_missing(error: &BundledAppError) -> bool {
    matches!(
        error,
        BundledAppError::Read(app_package::PackageError::Io(io))
            if io.kind() == io::ErrorKind::NotFound
    )
}

/// The package to bundle, found at `path` ([`path`]), or `None` and then no
/// App update is ever sent. Says so in the log, once: this runs once, at
/// start.
pub fn load(path: Option<&Path>) -> Option<BundledApp> {
    let Some(path) = path else {
        tracing::warn!("no Device app package to bundle; App updates are off");
        return None;
    };
    match read(path) {
        Ok(Some(bundled)) => {
            let identity = bundled.identity();
            tracing::info!(
                path = %path.display(),
                version = %identity.version,
                sha256 = %identity.sha256,
                "Device app package bundled"
            );
            Some(bundled)
        }
        Ok(None) => {
            tracing::warn!(path = %path.display(), "no Device app package there; App updates are off");
            None
        }
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "cannot use the Device app package; App updates are off");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use app_package::{AppInfo, Package, SigningKey};
    use test_support::TempFolder;

    #[test]
    fn the_package_is_by_default_the_file_next_to_the_executable() {
        assert_eq!(
            path(
                None,
                Some(Path::new("C:/Program Files/TinyThing/tray-app.exe"))
            ),
            Some(PathBuf::from("C:/Program Files/TinyThing").join("device-app.ttapp"))
        );
    }

    #[test]
    fn a_given_path_wins_over_the_default() {
        assert_eq!(
            path(
                Some(Path::new("D:/builds/my-app.ttapp")),
                Some(Path::new("C:/TinyThing/tray-app.exe"))
            ),
            Some(PathBuf::from("D:/builds/my-app.ttapp"))
        );
    }

    #[test]
    fn without_an_option_or_an_executable_there_is_no_path() {
        assert_eq!(path(None, None), None);
    }

    fn package() -> Package {
        let info = AppInfo {
            version: protocol::SoftwareVersion::new(0, 3, 0),
            target: "aarch64-unknown-linux-musl".to_owned(),
            local_protocol: protocol::local::LOCAL_PROTOCOL_VERSION,
        };
        app_package::build(b"program".to_vec(), info, &SigningKey::from_bytes(&[7; 32]))
    }

    #[test]
    fn a_package_file_is_read() {
        let folder = TempFolder::new("bundled-app-read");
        let file = folder.path().join(DEFAULT_FILE_NAME);
        package()
            .write_to(&mut std::fs::File::create(&file).unwrap())
            .unwrap();

        let bundled = read(&file).unwrap().expect("a package");

        assert_eq!(bundled.identity().version.to_string(), "0.3.0");
    }

    #[test]
    fn no_file_is_no_package_and_not_an_error() {
        let folder = TempFolder::new("bundled-app-missing");
        assert!(
            read(&folder.path().join(DEFAULT_FILE_NAME))
                .unwrap()
                .is_none()
        );
        assert!(load(Some(&folder.path().join(DEFAULT_FILE_NAME))).is_none());
    }

    #[test]
    fn a_file_that_is_not_a_package_is_an_error() {
        let folder = TempFolder::new("bundled-app-garbage");
        let file = folder.path().join(DEFAULT_FILE_NAME);
        std::fs::write(&file, b"not a package at all").unwrap();

        assert!(read(&file).is_err());
        assert!(load(Some(&file)).is_none());
    }

    #[test]
    fn a_package_file_cut_short_is_an_error_and_is_not_bundled() {
        let folder = TempFolder::new("bundled-app-cut");
        let file = folder.path().join(DEFAULT_FILE_NAME);
        let mut bytes = Vec::new();
        package().write_to(&mut bytes).unwrap();
        bytes.truncate(bytes.len() - 1);
        std::fs::write(&file, bytes).unwrap();

        assert!(read(&file).is_err());
        assert!(load(Some(&file)).is_none());
    }
}
