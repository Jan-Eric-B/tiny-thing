//! The pending update: an installer an earlier check downloaded and nobody
//! installed yet, kept in the app's local data folder until a click or the
//! next start installs it.
//!
//! Two files: the installer, and a version sidecar that names the release
//! (its version and the release manifest the installer's signature is checked
//! against). The sidecar is written last and deleted first, so it is what
//! makes an update pending: an installer without one is a leftover.

use super::Release;
use protocol::SoftwareVersion;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const INSTALLER: &str = "pending-installer.bin";
const SIDECAR: &str = "pending-update.json";

/// The pending update's two files in a folder of their own.
#[derive(Debug, Clone)]
pub struct PendingStore {
    folder: PathBuf,
}

/// What the sidecar holds.
#[derive(Debug, Serialize, Deserialize)]
struct Sidecar {
    version: String,
    manifest: serde_json::Value,
}

impl PendingStore {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    fn installer(&self) -> PathBuf {
        self.folder.join(INSTALLER)
    }

    fn sidecar(&self) -> PathBuf {
        self.folder.join(SIDECAR)
    }

    /// Keeps `installer` as the pending update of `release`, replacing any
    /// other.
    pub fn store(&self, release: &Release, installer: &[u8]) -> io::Result<()> {
        fs::create_dir_all(&self.folder)?;
        // An older sidecar must not name the new installer while it is
        // written.
        remove(&self.sidecar())?;
        write_whole(&self.installer(), installer)?;
        let sidecar = Sidecar {
            version: release.version.to_string(),
            manifest: release.manifest.clone(),
        };
        write_whole(&self.sidecar(), &serde_json::to_vec(&sidecar)?)
    }

    /// The release of the pending update, if there is one. A leftover
    /// installer, or a sidecar that cannot be read, is deleted (and logged):
    /// nothing is pending then.
    pub fn load(&self) -> Option<Release> {
        match self.read_sidecar() {
            Ok(Some(release)) if self.installer().is_file() => Some(release),
            Ok(Some(release)) => {
                tracing::warn!(version = %release.version, "the pending update has no installer; deleting it");
                self.discard();
                None
            }
            Ok(None) => {
                if self.installer().exists() {
                    tracing::warn!("deleting an installer that no update names");
                    self.discard();
                }
                None
            }
            Err(error) => {
                tracing::warn!(%error, "cannot read the pending update; deleting it");
                self.discard();
                None
            }
        }
    }

    /// Consumes the pending update: reads it, then deletes both files, the
    /// sidecar first, before the caller launches the installer. `Ok(None)`
    /// when nothing is pending; an error when the update cannot be read or the
    /// sidecar cannot be deleted (installing it then could repeat at every
    /// start).
    pub fn take(&self) -> io::Result<Option<(Release, Vec<u8>)>> {
        let Some(release) = self.load() else {
            return Ok(None);
        };
        let installer = fs::read(self.installer())?;
        remove(&self.sidecar())?;
        if let Err(error) = remove(&self.installer()) {
            // Nothing names it any more: the next start deletes it.
            tracing::warn!(%error, "cannot delete the pending installer");
        }
        Ok(Some((release, installer)))
    }

    /// Deletes the pending update, if there is one. Failures are logged.
    pub fn discard(&self) {
        for path in [self.sidecar(), self.installer()] {
            if let Err(error) = remove(&path) {
                tracing::warn!(%error, path = %path.display(), "cannot delete the pending update");
            }
        }
    }

    fn read_sidecar(&self) -> io::Result<Option<Release>> {
        let bytes = match fs::read(self.sidecar()) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let sidecar: Sidecar = serde_json::from_slice(&bytes)?;
        let version = sidecar
            .version
            .parse::<SoftwareVersion>()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        Ok(Some(Release {
            version,
            manifest: sidecar.manifest,
        }))
    }
}

/// Writes `bytes` to a temporary file next to `path`, then renames it, so
/// `path` holds either all of them or what it held before.
fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let partial = path.with_extension("part");
    fs::write(&partial, bytes)?;
    fs::rename(&partial, path)
}

/// Deletes `path`; one that is not there is as good.
fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
pub(super) mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A folder of its own under the temporary folder, removed when dropped.
    pub struct Folder(pub PathBuf);

    impl Folder {
        pub fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "tiny-thing-self-update-{}-{name}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            Self(path)
        }

        pub fn store(&self) -> PendingStore {
            PendingStore::new(self.0.clone())
        }

        /// The names of the files in the folder, sorted.
        pub fn files(&self) -> Vec<String> {
            let Ok(entries) = fs::read_dir(&self.0) else {
                return Vec::new();
            };
            let mut names: Vec<String> = entries
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub fn release(version: SoftwareVersion) -> Release {
        Release {
            version,
            manifest: serde_json::json!({ "version": version.to_string(), "platforms": {} }),
        }
    }

    const NEWER: SoftwareVersion = SoftwareVersion::new(0, 3, 0);

    #[test]
    fn a_stored_update_is_pending() {
        let folder = Folder::new("stored");
        let store = folder.store();
        store.store(&release(NEWER), b"installer").unwrap();
        assert_eq!(store.load(), Some(release(NEWER)));
        assert_eq!(folder.files(), [INSTALLER, SIDECAR]);
    }

    #[test]
    fn nothing_is_pending_in_a_new_folder() {
        let folder = Folder::new("new");
        assert_eq!(folder.store().load(), None);
        assert_eq!(folder.store().take().unwrap(), None);
    }

    #[test]
    fn taking_the_update_deletes_both_files() {
        let folder = Folder::new("take");
        let store = folder.store();
        store.store(&release(NEWER), b"installer").unwrap();
        assert_eq!(
            store.take().unwrap(),
            Some((release(NEWER), b"installer".to_vec()))
        );
        assert!(folder.files().is_empty());
        assert_eq!(store.load(), None);
    }

    #[test]
    fn a_discarded_update_is_gone() {
        let folder = Folder::new("discard");
        let store = folder.store();
        store.store(&release(NEWER), b"installer").unwrap();
        store.discard();
        assert!(folder.files().is_empty());
        // Discarding nothing is fine too.
        store.discard();
    }

    #[test]
    fn a_new_update_replaces_the_pending_one() {
        let folder = Folder::new("replace");
        let store = folder.store();
        store.store(&release(NEWER), b"old").unwrap();
        let newest = SoftwareVersion::new(0, 4, 0);
        store.store(&release(newest), b"new").unwrap();
        assert_eq!(
            store.take().unwrap(),
            Some((release(newest), b"new".to_vec()))
        );
    }

    #[test]
    fn an_installer_without_a_sidecar_is_a_leftover_and_deleted() {
        let folder = Folder::new("leftover");
        fs::create_dir_all(&folder.0).unwrap();
        fs::write(folder.0.join(INSTALLER), b"installer").unwrap();
        assert_eq!(folder.store().load(), None);
        assert!(folder.files().is_empty());
    }

    #[test]
    fn a_sidecar_without_an_installer_is_deleted() {
        let folder = Folder::new("no-installer");
        let store = folder.store();
        store.store(&release(NEWER), b"installer").unwrap();
        fs::remove_file(folder.0.join(INSTALLER)).unwrap();
        assert_eq!(store.load(), None);
        assert!(folder.files().is_empty());
    }

    #[test]
    fn an_unreadable_sidecar_deletes_the_update() {
        let folder = Folder::new("unreadable");
        let store = folder.store();
        store.store(&release(NEWER), b"installer").unwrap();
        fs::write(folder.0.join(SIDECAR), b"{ not json").unwrap();
        assert_eq!(store.load(), None);
        assert!(folder.files().is_empty());

        store.store(&release(NEWER), b"installer").unwrap();
        fs::write(
            folder.0.join(SIDECAR),
            br#"{ "version": "0.3.0-beta", "manifest": {} }"#,
        )
        .unwrap();
        assert_eq!(store.load(), None);
        assert!(folder.files().is_empty());
    }
}
