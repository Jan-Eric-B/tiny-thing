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
//! | `state` | [`UpdateState`] (a format byte, then postcard), replaced whole by a rename |
//! | `state.unreadable` | a `state` that could not be read, set aside |
//!
//! Links are relative symbolic links on Unix, switched by renaming a new link
//! over the old one, so a reader sees the old or the new one and never none.
//! Elsewhere (the Simulator on Windows, tests) a link is a small file holding
//! the same relative path.

use super::state::UpdateState;
use app_package::Manifest;
use protocol::{PackageIdentity, Sha256Hash};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The Device app program's file name.
pub(crate) const PROGRAM: &str = "device-app";
const MANIFEST: &str = "manifest";
const VERSIONS: &str = "versions";
const STAGING: &str = "staging";
const STATE: &str = "state";
const UNREADABLE_STATE: &str = "state.unreadable";
const CURRENT: &str = "current";
const PREVIOUS: &str = "previous";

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

/// What [`AppDir::load_state`] found.
#[derive(Debug)]
pub(crate) enum Loaded {
    /// No `state` yet.
    Missing,
    Read(UpdateState),
    /// A `state` that cannot be read (damaged, or another format).
    Unreadable,
}

/// The Device app's folder on the app partition, and the built-in copy in
/// TinyThing OS.
#[derive(Debug, Clone)]
pub struct AppDir {
    root: PathBuf,
    builtin: PathBuf,
    /// Fails the steps that change the disk, for tests of what a stop at
    /// any point leaves behind.
    #[cfg(test)]
    faults: Option<std::sync::Arc<Faults>>,
}

static STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);

impl AppDir {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>, builtin: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            builtin: builtin.into(),
            #[cfg(test)]
            faults: None,
        }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The program the Device app's unit starts: the one `current` links to
    /// if that is an executable file, else the built-in copy. The same rule
    /// as the unit's launcher (`tinything-app-launcher` in
    /// `os/meta-tinything/recipes-tinything/tinything-device/files`).
    #[must_use]
    pub fn current_program(&self) -> PathBuf {
        match self.running() {
            Ok(Some(name)) => self.program(&name),
            _ => self.builtin.clone(),
        }
    }

    /// The version folder whose program the Device app's unit starts, as
    /// [`current_program`](Self::current_program) decides; `None`: the
    /// built-in copy. An error when `current` is not a link this Device
    /// daemon wrote, whose program it cannot name.
    pub(crate) fn running(&self) -> io::Result<Option<String>> {
        let Some(name) = self.link(Link::Current)? else {
            return Ok(None);
        };
        Ok(self.launchable(&name).then_some(name))
    }

    /// Whether the version folder `name` holds a program the launcher
    /// starts: a regular file (links followed) that is executable.
    pub(crate) fn launchable(&self, name: &str) -> bool {
        fs::metadata(self.program(name))
            .is_ok_and(|metadata| metadata.is_file() && is_executable(&metadata))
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

    fn program(&self, name: &str) -> PathBuf {
        self.version(name).join(PROGRAM)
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

    /// The version folder `link` names; `None` when there is no such link.
    /// An error for a link to anything but a version folder: this Device
    /// daemon never writes one, and taking it for none would let the
    /// folder it names be removed.
    pub(crate) fn link(&self, link: Link) -> io::Result<Option<String>> {
        let target = match read_link(&self.root.join(link.name())) {
            Ok(target) => target,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        target
            .strip_prefix(VERSIONS)
            .ok()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty() && !name.contains(['/', '\\']))
            .map(|name| Some(name.to_owned()))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "the {} link names {}, not a version folder",
                        link.name(),
                        target.display()
                    ),
                )
            })
    }

    /// Points `link` at the version folder `name`, or removes it (`None`).
    pub(crate) fn point(&self, link: Link, name: Option<&str>) -> io::Result<()> {
        self.step()?;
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
        let name = Self::name_of(manifest.payload_sha256);
        let folder = self.version(&name);
        fs::create_dir_all(&folder)?;
        make_executable(staged)?;
        self.step()?;
        fs::rename(staged, folder.join(PROGRAM))?;
        let manifest = postcard::to_stdvec(manifest).map_err(io::Error::other)?;
        self.step()?;
        write_replacing(&folder.join(MANIFEST), &manifest)?;
        sync_folder(&folder)?;
        sync_folder(&self.root.join(VERSIONS))?;
        Ok(name)
    }

    /// Which Device app the version folder `name` holds, as its manifest
    /// says.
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
        let mut hex = sha256.to_string();
        hex.truncate(16);
        hex
    }

    /// Removes every version folder but `kept`. Cleaning up never fails an
    /// App update: what cannot be removed is logged and tried again the
    /// next time.
    pub(crate) fn remove_all_but(&self, kept: &[&str]) {
        let entries = match fs::read_dir(self.root.join(VERSIONS)) {
            Ok(entries) => entries,
            Err(error) => {
                tracing::warn!(%error, "cannot list the Device apps installed");
                return;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    tracing::warn!(%error, "cannot list the Device apps installed");
                    continue;
                }
            };
            let name = entry.file_name();
            if kept.iter().any(|kept| name == *kept) {
                continue;
            }
            tracing::info!(name = %name.to_string_lossy(), "removing a Device app no longer needed");
            if let Err(error) = self.step().and_then(|()| fs::remove_dir_all(entry.path())) {
                tracing::warn!(%error, name = %name.to_string_lossy(), "cannot remove a Device app no longer needed");
            }
        }
    }

    /// The kept state. Unreadable only when its bytes do not decode; an
    /// error when they cannot be read (the disk failed, say), which says
    /// nothing about the state itself.
    pub(crate) fn load_state(&self) -> io::Result<Loaded> {
        let path = self.root.join(STATE);
        match fs::read(&path) {
            Ok(bytes) => match UpdateState::from_bytes(&bytes) {
                Ok(state) => Ok(Loaded::Read(state)),
                Err(error) => {
                    tracing::error!(%error, path = %path.display(), "App update state unreadable");
                    Ok(Loaded::Unreadable)
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Loaded::Missing),
            Err(error) => Err(error),
        }
    }

    /// Moves an unreadable `state` aside to `state.unreadable` (replacing an
    /// older one there), for a look later.
    pub(crate) fn set_aside_state(&self) {
        if let Err(error) = self
            .step()
            .and_then(|()| fs::rename(self.root.join(STATE), self.root.join(UNREADABLE_STATE)))
        {
            tracing::warn!(%error, "cannot set the unreadable App update state aside");
        }
    }

    /// Replaces the kept state, on disk before this returns.
    pub(crate) fn save_state(&self, state: &UpdateState) -> io::Result<()> {
        self.step()?;
        write_replacing(&self.root.join(STATE), &state.to_bytes())
    }

    /// One step that changes the disk: fails where the test's [`Faults`]
    /// say so. Nothing outside tests.
    #[cfg(test)]
    fn step(&self) -> io::Result<()> {
        match &self.faults {
            Some(faults) => faults.step(),
            None => Ok(()),
        }
    }

    #[cfg(not(test))]
    #[allow(clippy::unnecessary_wraps, clippy::unused_self)]
    fn step(&self) -> io::Result<()> {
        Ok(())
    }

    /// This folder, with its steps failing as `faults` say.
    #[cfg(test)]
    pub(crate) fn with_faults(&self, faults: Faults) -> Self {
        Self {
            faults: Some(std::sync::Arc::new(faults)),
            ..self.clone()
        }
    }
}

/// Which steps that change the disk fail, counted from 0 (tests only).
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct Faults {
    fail_at: usize,
    /// Only step `fail_at` fails, not those after it.
    once: bool,
    steps: std::sync::atomic::AtomicUsize,
}

#[cfg(test)]
impl Faults {
    /// The power goes at step `at`: it and every step after it fail.
    pub(crate) fn power_lost_at(at: usize) -> Self {
        Self {
            fail_at: at,
            once: false,
            steps: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Step `at` fails, those after it work again.
    pub(crate) fn once_at(at: usize) -> Self {
        Self {
            once: true,
            ..Self::power_lost_at(at)
        }
    }

    /// How many steps were taken (failed ones included).
    pub(crate) fn steps(&self) -> usize {
        self.steps.load(Ordering::SeqCst)
    }

    fn step(&self) -> io::Result<()> {
        let step = self.steps.fetch_add(1, Ordering::SeqCst);
        if step == self.fail_at || (!self.once && step > self.fail_at) {
            Err(io::Error::other(format!("a fault at step {step}")))
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
impl AppDir {
    /// The steps taken so far, if this folder has [`Faults`].
    pub(crate) fn steps(&self) -> Option<usize> {
        self.faults.as_ref().map(|faults| faults.steps())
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

/// The launcher's `-x`, for the root it runs as: any execute bit.
#[cfg(unix)]
fn is_executable(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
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
fn is_executable(_metadata: &fs::Metadata) -> bool {
    true
}

#[cfg(not(unix))]
fn sync_folder(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> (test_support::TempFolder, AppDir) {
        let folder = test_support::TempFolder::new(name);
        let dir = AppDir::new(folder.path().join("opt"), folder.path().join("builtin"));
        dir.prepare().unwrap();
        (folder, dir)
    }

    #[test]
    fn a_link_to_anything_but_a_version_folder_is_an_error_not_the_built_in_copy() {
        let (_folder, dir) = folder("layout-foreign-link");
        write_link(Path::new("/usr/lib/tinything"), &dir.root().join(CURRENT)).unwrap();

        assert!(dir.link(Link::Current).is_err());
        assert_eq!(dir.current_program(), dir.builtin());
    }

    #[test]
    fn current_naming_a_folder_without_its_program_runs_the_built_in_copy() {
        let (_folder, dir) = folder("layout-no-program");
        fs::create_dir_all(dir.version("0123456789abcdef")).unwrap();
        dir.point(Link::Current, Some("0123456789abcdef")).unwrap();

        assert_eq!(dir.running().unwrap(), None);
        assert_eq!(dir.current_program(), dir.builtin());
    }

    #[cfg(unix)]
    #[test]
    fn current_naming_a_program_that_is_not_executable_runs_the_built_in_copy() {
        use std::os::unix::fs::PermissionsExt;
        let (_folder, dir) = folder("layout-not-executable");
        fs::create_dir_all(dir.version("0123456789abcdef")).unwrap();
        let program = dir.program("0123456789abcdef");
        fs::write(&program, b"program").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o644)).unwrap();
        dir.point(Link::Current, Some("0123456789abcdef")).unwrap();

        assert_eq!(dir.current_program(), dir.builtin());
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(dir.current_program(), program);
    }

    #[test]
    fn a_state_that_cannot_be_read_is_an_error_not_unreadable() {
        let (_folder, dir) = folder("layout-state-read-error");
        // Reading a folder fails, as a failing disk does.
        fs::create_dir(dir.root().join(STATE)).unwrap();

        assert!(dir.load_state().is_err());
    }

    #[test]
    fn an_unreadable_state_can_be_set_aside() {
        let (_folder, dir) = folder("layout-unreadable-state");
        fs::write(dir.root().join(STATE), b"\x01junk").unwrap();

        assert!(matches!(dir.load_state(), Ok(Loaded::Unreadable)));
        dir.set_aside_state();

        assert!(matches!(dir.load_state(), Ok(Loaded::Missing)));
        assert_eq!(
            fs::read(dir.root().join(UNREADABLE_STATE)).unwrap(),
            b"\x01junk"
        );
    }
}
