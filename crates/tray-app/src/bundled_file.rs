//! The packages the Tray app sends to the Device, and where they are found:
//! the Device app package when the Device runs another Device app (an App
//! update, ADR-0009) and the TinyThing OS package when it runs an older
//! TinyThing OS (an OS update, ticket 14). Until the Tray app's installer
//! bundles and signs them (ticket 16), each is a file: the path its option
//! names (`--device-app-package`, `--os-package`), else its default file name
//! next to the executable ([`DEVICE_APP_FILE_NAME`], [`OS_FILE_NAME`]).

use protocol::PackageIdentity;
use std::fmt::Display;
use std::io;
use std::path::{Path, PathBuf};
use tray_core::app_update::{BundledApp, BundledAppError};
use tray_core::os_update::{BundledOs, BundledOsError, OsOrigin};

/// The file name of the Device app package next to the executable, when
/// `--device-app-package` is not given: what `app-package pack` is asked to
/// write for a Tray app that bundles its Device app.
pub const DEVICE_APP_FILE_NAME: &str = "device-app.ttapp";

/// The file name of the TinyThing OS package next to the executable, when
/// `--os-package` is not given: what `release-tool` is asked to write for a
/// Tray app that bundles its TinyThing OS.
pub const OS_FILE_NAME: &str = "tinything-os.ttos";

/// How a package's path came about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Located {
    /// The path the option names.
    Given,
    /// The default file name in the folder of the executable.
    NextToExecutable,
}

/// The Device app package to bundle, found at `given` (`--device-app-package`)
/// else next to `executable`, or `None` and then no App update is ever sent.
/// Says so in the log, once: this runs once, at start.
pub fn device_app(given: Option<&Path>, executable: Option<&Path>) -> Option<BundledApp> {
    load(
        locate(given, executable, DEVICE_APP_FILE_NAME),
        &DEVICE_APP,
        |path, _| BundledApp::read(path),
        device_app_is_missing,
    )
}

/// The TinyThing OS package to bundle, found at `given` (`--os-package`,
/// [`OsOrigin::Explicit`]) else next to `executable` ([`OsOrigin::Bundled`]),
/// or `None` and then no OS update is ever sent. Says so in the log, once:
/// this runs once, at start.
pub fn os(given: Option<&Path>, executable: Option<&Path>) -> Option<BundledOs> {
    load(
        locate(given, executable, OS_FILE_NAME),
        &OS,
        |path, located| BundledOs::read(path, os_origin(located)),
        os_is_missing,
    )
}

/// How the Tray app came by an OS package found as `located`.
fn os_origin(located: Located) -> OsOrigin {
    match located {
        Located::Given => OsOrigin::Explicit,
        Located::NextToExecutable => OsOrigin::Bundled,
    }
}

fn device_app_is_missing(error: &BundledAppError) -> bool {
    matches!(
        error,
        BundledAppError::Read(app_package::PackageError::Io(io))
            if io.kind() == io::ErrorKind::NotFound
    )
}

fn os_is_missing(error: &BundledOsError) -> bool {
    matches!(
        error,
        BundledOsError::Read(os_package::PackageError::Io(io))
            if io.kind() == io::ErrorKind::NotFound
    )
}

/// What the log calls one kind of package and the Device updates it makes.
struct Kind {
    package: &'static str,
    updates: &'static str,
}

const DEVICE_APP: Kind = Kind {
    package: "Device app package",
    updates: "App updates",
};

const OS: Kind = Kind {
    package: "TinyThing OS package",
    updates: "OS updates",
};

/// A package the log tells by its identity.
trait Identified {
    fn identity(&self) -> PackageIdentity;
}

impl Identified for BundledApp {
    fn identity(&self) -> PackageIdentity {
        BundledApp::identity(self)
    }
}

impl Identified for BundledOs {
    fn identity(&self) -> PackageIdentity {
        BundledOs::identity(self)
    }
}

/// Where a package is looked for and how that came about: `given`, else
/// `default_name` in the folder of `executable`. `None` when neither says
/// (no option, and the executable is unknown).
fn locate(
    given: Option<&Path>,
    executable: Option<&Path>,
    default_name: &str,
) -> Option<(PathBuf, Located)> {
    match given {
        Some(given) => Some((given.to_path_buf(), Located::Given)),
        None => executable
            .and_then(Path::parent)
            .map(|folder| (folder.join(default_name), Located::NextToExecutable)),
    }
}

/// The package `read` makes of the file `found` ([`locate`]), or `None`:
/// when nothing says where it is, when there is no such file (`is_missing`)
/// and when the file cannot be read or is not such a package. Each says so
/// in the log.
fn load<T: Identified, E: Display>(
    found: Option<(PathBuf, Located)>,
    kind: &Kind,
    read: impl FnOnce(&Path, Located) -> Result<T, E>,
    is_missing: impl Fn(&E) -> bool,
) -> Option<T> {
    let Kind { package, updates } = kind;
    let Some((path, located)) = found else {
        tracing::warn!("no {package} to bundle; {updates} are off");
        return None;
    };
    match read(&path, located) {
        Ok(bundled) => {
            let identity = bundled.identity();
            tracing::info!(
                path = %path.display(),
                ?located,
                version = %identity.version,
                sha256 = %identity.sha256,
                "{package} bundled"
            );
            Some(bundled)
        }
        Err(error) if is_missing(&error) => {
            tracing::warn!(path = %path.display(), "no {package} there; {updates} are off");
            None
        }
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "cannot use the {package}; {updates} are off");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use app_package::{AppInfo, Package};
    use protocol::SoftwareVersion;
    use test_support::TempFolder;

    #[test]
    fn a_package_is_by_default_the_file_next_to_the_executable() {
        assert_eq!(
            locate(
                None,
                Some(Path::new("C:/Program Files/TinyThing/tray-app.exe")),
                DEVICE_APP_FILE_NAME
            ),
            Some((
                PathBuf::from("C:/Program Files/TinyThing").join("device-app.ttapp"),
                Located::NextToExecutable
            ))
        );
    }

    #[test]
    fn a_given_path_wins_over_the_default() {
        assert_eq!(
            locate(
                Some(Path::new("D:/builds/my-os.ttos")),
                Some(Path::new("C:/TinyThing/tray-app.exe")),
                OS_FILE_NAME
            ),
            Some((PathBuf::from("D:/builds/my-os.ttos"), Located::Given))
        );
    }

    #[test]
    fn without_an_option_or_an_executable_there_is_no_package() {
        assert_eq!(locate(None, None, OS_FILE_NAME), None);
        assert!(device_app(None, None).is_none());
        assert!(os(None, None).is_none());
    }

    fn device_app_package() -> Package {
        let info = AppInfo {
            version: SoftwareVersion::new(0, 3, 0),
            target: "aarch64-unknown-linux-musl".to_owned(),
            local_protocol: protocol::local::LOCAL_PROTOCOL_VERSION,
        };
        app_package::build(
            b"program".to_vec(),
            info,
            &app_package::SigningKey::from_bytes(&[7; 32]),
        )
    }

    fn write_os_package(file: &Path) {
        let boot: Vec<u8> = (0..4_000).map(|i| (i % 249) as u8 + 1).collect();
        let root: Vec<u8> = (0..9_000).map(|i| (i % 241) as u8).collect();
        let package = os_package::build(
            SoftwareVersion::new(0, 3, 0),
            &boot,
            &root,
            &os_package::SigningKey::from_bytes(&[7; 32]),
        )
        .unwrap();
        package
            .write_to(&mut std::fs::File::create(file).unwrap())
            .unwrap();
    }

    #[test]
    fn a_device_app_package_file_is_loaded() {
        let folder = TempFolder::new("bundled-app-read");
        let file = folder.path().join(DEVICE_APP_FILE_NAME);
        device_app_package()
            .write_to(&mut std::fs::File::create(&file).unwrap())
            .unwrap();

        let bundled = device_app(Some(&file), None).expect("a package");

        assert_eq!(bundled.identity().version.to_string(), "0.3.0");
    }

    #[test]
    fn an_os_package_file_is_loaded_with_the_origin_it_came_by() {
        let folder = TempFolder::new("bundled-os-read");
        let file = folder.path().join(OS_FILE_NAME);
        write_os_package(&file);

        let given = os(Some(&file), None).expect("a package");
        assert_eq!(given.identity().version.to_string(), "0.3.0");
        assert_eq!(given.origin(), OsOrigin::Explicit);

        let executable = folder.path().join("tray-app.exe");
        let next_to_it = os(None, Some(&executable)).expect("a package");
        assert_eq!(next_to_it.origin(), OsOrigin::Bundled);
    }

    #[test]
    fn no_file_is_no_package_and_not_an_error() {
        let folder = TempFolder::new("bundled-missing");
        let app_file = folder.path().join(DEVICE_APP_FILE_NAME);
        let os_file = folder.path().join(OS_FILE_NAME);

        assert!(device_app_is_missing(
            &BundledApp::read(&app_file).unwrap_err()
        ));
        assert!(os_is_missing(
            &BundledOs::read(&os_file, OsOrigin::Bundled).unwrap_err()
        ));
        assert!(device_app(Some(&app_file), None).is_none());
        assert!(os(Some(&os_file), None).is_none());
    }

    #[test]
    fn a_file_that_is_not_a_package_is_an_error() {
        let folder = TempFolder::new("bundled-garbage");
        let file = folder.path().join("garbage");
        std::fs::write(&file, b"not a package at all").unwrap();

        assert!(!device_app_is_missing(
            &BundledApp::read(&file).unwrap_err()
        ));
        assert!(!os_is_missing(
            &BundledOs::read(&file, OsOrigin::Bundled).unwrap_err()
        ));
        assert!(device_app(Some(&file), None).is_none());
        assert!(os(Some(&file), None).is_none());
    }

    #[test]
    fn a_package_file_cut_short_is_an_error_and_is_not_bundled() {
        let folder = TempFolder::new("bundled-cut");
        let app_file = folder.path().join(DEVICE_APP_FILE_NAME);
        let mut bytes = Vec::new();
        device_app_package().write_to(&mut bytes).unwrap();
        bytes.truncate(bytes.len() - 1);
        std::fs::write(&app_file, bytes).unwrap();
        let os_file = folder.path().join(OS_FILE_NAME);
        write_os_package(&os_file);
        let mut bytes = std::fs::read(&os_file).unwrap();
        bytes.truncate(bytes.len() - 1);
        std::fs::write(&os_file, bytes).unwrap();

        assert!(!device_app_is_missing(
            &BundledApp::read(&app_file).unwrap_err()
        ));
        assert!(!os_is_missing(
            &BundledOs::read(&os_file, OsOrigin::Bundled).unwrap_err()
        ));
        assert!(device_app(Some(&app_file), None).is_none());
        assert!(os(Some(&os_file), None).is_none());
    }

    /// The release configuration bundles the signed Device app package next
    /// to the executable under the name the Tray app looks for there.
    #[test]
    fn the_release_bundle_puts_the_device_app_package_where_it_is_looked_for() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.release.conf.json")).unwrap();
        let resources = conf["bundle"]["resources"].as_object().unwrap();
        assert_eq!(resources.len(), 1, "{resources:?}");
        assert_eq!(resources.values().next().unwrap(), DEVICE_APP_FILE_NAME);
    }
}
