//! The Device app's folder on the app partition (`/opt/tinything` on the
//! Device):
//!
//! | Path | What |
//! | --- | --- |
//! | `versions/<hash>/device-app` | a Device app from an App update; `<hash>` is the first 16 hex digits of its SHA-256 |
//! | `versions/<hash>/manifest` | its package's manifest (postcard) |
//! | `current` | link to the `versions/<hash>` that runs; none: the built-in copy runs |
//! | `previous` | link to the one before it; none: the built-in copy |
//! | `staging/` | packages arriving, removed when refused or abandoned |
//! | `state` | [`UpdateState`] (postcard), replaced whole by a rename |
//!
//! Links are relative symbolic links on Unix, switched by renaming a new link
//! over the old one, so a reader sees the old or the new one and never none.
//! Elsewhere (the Simulator on Windows, tests) a link is a small file holding
//! the same relative path.

use app_package::Manifest;
use protocol::{AppUpdateState, PackageIdentity, RollbackReason, Sha256Hash};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The Device app program's file name.
pub const PROGRAM: &str = "device-app";
const MANIFEST: &str = "manifest";
const VERSIONS: &str = "versions";
const STAGING: &str = "staging";
const STATE: &str = "state";
const CURRENT: &str = "current";
const PREVIOUS: &str = "previous";

/// What the Device daemon keeps about App updates across restarts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UpdateState {
    /// The Device app on trial, if one is.
    pub(crate) trial: Option<TrialRecord>,
    /// Device apps that failed their trial; refused from then on.
    pub(crate) failed: Vec<FailedApp>,
    /// The outcome to report while no update is under way: Idle, or the last
    /// rollback.
    pub(crate) outcome: AppUpdateState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TrialRecord {
    pub(crate) app: PackageIdentity,
    /// How often the Device daemon stopped (restart, reboot) during it.
    pub(crate) interruptions: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FailedApp {
    pub(crate) app: PackageIdentity,
    pub(crate) reason: RollbackReason,
    /// The newest Crash report of the Device app when it was rolled back.
    pub(crate) crash_report: Option<String>,
}

impl UpdateState {
    pub(crate) fn failed_before(&self, sha256: Sha256Hash) -> bool {
        self.failed.iter().any(|failed| failed.app.sha256 == sha256)
    }
}

/// Which link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Link {
    Current,
    Previous,
}

impl Link {
    fn name(self) -> &'static str {
        match self {
            Self::Current => CURRENT,
            Self::Previous => PREVIOUS,
        }
    }
}

/// The Device app's folder on the app partition, and the built-in copy in
/// TinyThing OS.
#[derive(Debug, Clone)]
pub struct AppDir {
    root: PathBuf,
    builtin: PathBuf,
}

static STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);

impl AppDir {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>, builtin: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            builtin: builtin.into(),
        }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The program the Device app's unit starts: the one `current` links to,
    /// else the built-in copy.
    #[must_use]
    pub fn current_program(&self) -> PathBuf {
        match self.link(Link::Current) {
            Ok(Some(name)) => {
                let program = self.version(&name).join(PROGRAM);
                if program.is_file() {
                    return program;
                }
                self.builtin.clone()
            }
            _ => self.builtin.clone(),
        }
    }

    /// The staging folder, where packages arrive.
    #[must_use]
    pub fn staging(&self) -> PathBuf {
        self.root.join(STAGING)
    }

    pub(crate) fn builtin(&self) -> &Path {
        &self.builtin
    }

    fn version(&self, name: &str) -> PathBuf {
        self.root.join(VERSIONS).join(name)
    }

    /// Makes the folders and empties the staging folder (what a stopped
    /// Device daemon left there).
    pub(crate) fn prepare(&self) -> io::Result<()> {
        fs::create_dir_all(self.root.join(VERSIONS))?;
        let staging = self.staging();
        if staging.exists() {
            fs::remove_dir_all(&staging)?;
        }
        fs::create_dir_all(staging)
    }

    /// A new file in the staging folder, and its path.
    pub(crate) fn new_staging_file(&self) -> io::Result<(PathBuf, File)> {
        let path = self.staging().join(format!(
            "{}.part",
            STAGING_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let file = File::create(&path)?;
        Ok((path, file))
    }

    /// The version folder `link` names, if it is there.
    pub(crate) fn link(&self, link: Link) -> io::Result<Option<String>> {
        let target = match read_link(&self.root.join(link.name())) {
            Ok(target) => target,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let name = target
            .strip_prefix(VERSIONS)
            .ok()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty() && !name.contains(['/', '\\']))
            .map(str::to_owned);
        Ok(name)
    }

    /// Points `link` at the version folder `name`, or removes it (`None`).
    pub(crate) fn point(&self, link: Link, name: Option<&str>) -> io::Result<()> {
        let path = self.root.join(link.name());
        match name {
            Some(name) => {
                let new = self.root.join(format!(".{}.new", link.name()));
                remove_if_there(&new)?;
                write_link(&Path::new(VERSIONS).join(name), &new)?;
                fs::rename(&new, &path)?;
            }
            None => remove_if_there(&path)?,
        }
        sync_folder(&self.root)
    }

    /// Moves the staged program at `staged` (already synced to the disk) into
    /// its version folder with its manifest, both on disk before this
    /// returns. Returns the folder's name.
    pub(crate) fn install(&self, staged: &Path, manifest: &Manifest) -> io::Result<String> {
        let name = version_name(manifest.payload_sha256);
        let folder = self.version(&name);
        fs::create_dir_all(&folder)?;
        make_executable(staged)?;
        fs::rename(staged, folder.join(PROGRAM))?;
        let manifest = postcard::to_stdvec(manifest).map_err(io::Error::other)?;
        write_replacing(&folder.join(MANIFEST), &manifest)?;
        sync_folder(&folder)?;
        sync_folder(&self.root.join(VERSIONS))?;
        Ok(name)
    }

    /// Which Device app the version folder `name` holds.
    pub(crate) fn identity(&self, name: &str) -> io::Result<PackageIdentity> {
        let bytes = fs::read(self.version(name).join(MANIFEST))?;
        let manifest: Manifest = postcard::from_bytes(&bytes).map_err(io::Error::other)?;
        Ok(PackageIdentity {
            version: manifest.version,
            sha256: manifest.payload_sha256,
        })
    }

    /// The version folder of the Device app with hash `sha256`.
    pub(crate) fn name_of(sha256: Sha256Hash) -> String {
        version_name(sha256)
    }

    /// Removes every version folder no link names.
    pub(crate) fn remove_unlinked(&self) -> io::Result<()> {
        let kept = [self.link(Link::Current)?, self.link(Link::Previous)?];
        for entry in fs::read_dir(self.root.join(VERSIONS))? {
            let entry = entry?;
            let name = entry.file_name();
            if kept.iter().flatten().any(|kept| name == kept.as_str()) {
                continue;
            }
            tracing::info!(name = %name.to_string_lossy(), "removing a Device app no longer needed");
            fs::remove_dir_all(entry.path())?;
        }
        Ok(())
    }

    /// The kept state; the default when there is none, or it cannot be read
    /// (logged: the failed hashes are then forgotten).
    pub(crate) fn load_state(&self) -> UpdateState {
        let path = self.root.join(STATE);
        match fs::read(&path) {
            Ok(bytes) => postcard::from_bytes(&bytes).unwrap_or_else(|error| {
                tracing::error!(%error, path = %path.display(), "App update state unreadable; starting afresh");
                UpdateState::default()
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => UpdateState::default(),
            Err(error) => {
                tracing::error!(%error, path = %path.display(), "cannot read the App update state; starting afresh");
                UpdateState::default()
            }
        }
    }

    /// Replaces the kept state, on disk before this returns.
    pub(crate) fn save_state(&self, state: &UpdateState) -> io::Result<()> {
        let bytes = postcard::to_stdvec(state).map_err(io::Error::other)?;
        write_replacing(&self.root.join(STATE), &bytes)
    }
}

/// The SHA-256 of the file at `path`.
pub(crate) fn hash_file(path: &Path) -> io::Result<Sha256Hash> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(Sha256Hash(hasher.finalize().into()))
}

fn version_name(sha256: Sha256Hash) -> String {
    let mut hex = sha256.to_string();
    hex.truncate(16);
    hex
}

fn remove_if_there(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Writes `bytes` to a temporary file beside `path`, syncs it and renames it
/// over `path`.
fn write_replacing(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".new");
    let temporary = PathBuf::from(temporary);
    let mut file = File::create(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temporary, path)?;
    match path.parent() {
        Some(parent) => sync_folder(parent),
        None => Ok(()),
    }
}

#[cfg(unix)]
fn read_link(path: &Path) -> io::Result<PathBuf> {
    fs::read_link(path)
}

#[cfg(unix)]
fn write_link(target: &Path, path: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, path)
}

#[cfg(unix)]
fn make_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

#[cfg(unix)]
fn sync_folder(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

#[cfg(not(unix))]
fn read_link(path: &Path) -> io::Result<PathBuf> {
    Ok(PathBuf::from(fs::read_to_string(path)?.trim()))
}

#[cfg(not(unix))]
fn write_link(target: &Path, path: &Path) -> io::Result<()> {
    // Forward slashes, as on the Device.
    let target = target.to_string_lossy().replace('\\', "/");
    fs::write(path, target)
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(not(unix))]
fn sync_folder(_path: &Path) -> io::Result<()> {
    Ok(())
}
