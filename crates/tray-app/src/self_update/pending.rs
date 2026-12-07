//! The pending update: an installer an earlier check downloaded and nobody
//! installed yet, kept in the app's local data folder until a click or the
//! next start installs it; and the attempt, the version whose installer was
//! last launched.
//!
//! The pending update is two files: the installer, and a sidecar holding the
//! release manifest the installer's signature is checked against (its
//! version is the manifest's). The sidecar is written last and deleted
//! first, so it is what makes an update pending: an installer without one is
//! a leftover. Each file is written to a `.part` file first and then renamed.
//!
//! Taking the update for an install deletes both files and writes the
//! attempt before the installer is launched. A Tray app that starts with an
//! attempt newer than itself knows that the installer failed.

use super::Release;
use protocol::SoftwareVersion;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const INSTALLER: &str = "pending-installer.bin";
const SIDECAR: &str = "pending-update.json";
const ATTEMPT: &str = "attempt.json";

/// The pending update and the attempt, in a folder of their own.
#[derive(Debug, Clone)]
pub struct PendingStore {
    folder: PathBuf,
}

/// What the attempt file holds.
#[derive(Debug, Serialize, Deserialize)]
struct Attempt {
    version: String,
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

    fn attempt(&self) -> PathBuf {
        self.folder.join(ATTEMPT)
    }

    /// Keeps `installer` as the pending update of `release`, replacing any
    /// other. The files are written on a blocking thread.
    pub async fn store(&self, release: Release, installer: Vec<u8>) -> io::Result<()> {
        let store = self.clone();
        blocking(move || store.store_now(&release, &installer)).await
    }

    fn store_now(&self, release: &Release, installer: &[u8]) -> io::Result<()> {
        fs::create_dir_all(&self.folder)?;
        // An older sidecar must not name the new installer while it is
        // written.
        remove(&self.sidecar())?;
        write_whole(&self.installer(), installer)?;
        write_whole(&self.sidecar(), &serde_json::to_vec(release.manifest())?)
    }

    /// The release of the pending update, if there is one. When nothing is
    /// pending, whatever is left (an installer no sidecar names, a sidecar
    /// that cannot be read, `.part` files) is deleted, and logged.
    pub fn load(&self) -> Option<Release> {
        match self.read_sidecar() {
            Ok(Some(release)) if self.installer().is_file() => return Some(release),
            Ok(Some(release)) => {
                tracing::warn!(version = %release.version(), "the pending update has no installer; deleting it");
            }
            Ok(None) => {
                if self.installer().exists() {
                    tracing::warn!("deleting an installer that no update names");
                }
            }
            Err(error) => tracing::warn!(%error, "cannot read the pending update; deleting it"),
        }
        self.discard();
        None
    }

    /// Consumes the pending update for an install: reads it, deletes both
    /// files (the sidecar first) and records the attempt, before the caller
    /// launches the installer. `Ok(None)` when nothing is pending; an error
    /// when the update cannot be read, the sidecar cannot be deleted or the
    /// attempt cannot be recorded (installing then could repeat at every
    /// other start). The files are handled on a blocking thread.
    pub async fn take(&self) -> io::Result<Option<(Release, Vec<u8>)>> {
        let store = self.clone();
        blocking(move || store.take_now()).await
    }

    fn take_now(&self) -> io::Result<Option<(Release, Vec<u8>)>> {
        let Some(release) = self.load() else {
            return Ok(None);
        };
        let installer = fs::read(self.installer())?;
        remove(&self.sidecar())?;
        if let Err(error) = remove(&self.installer()) {
            // Nothing names it any more: the next start deletes it.
            tracing::warn!(%error, "cannot delete the pending installer");
        }
        let attempt = Attempt {
            version: release.version().to_string(),
        };
        write_whole(&self.attempt(), &serde_json::to_vec(&attempt)?)?;
        Ok(Some((release, installer)))
    }

    /// Deletes the pending update, if there is one, and what partial writes
    /// left. Failures are logged. The attempt stays.
    pub fn discard(&self) {
        let (sidecar, installer) = (self.sidecar(), self.installer());
        for path in [partial(&sidecar), partial(&installer), sidecar, installer] {
            remove_logged(&path);
        }
    }

    /// The version whose installer was last launched, if it is recorded. An
    /// attempt that cannot be read is deleted (and logged).
    pub fn attempted(&self) -> Option<SoftwareVersion> {
        let read = || -> io::Result<Option<SoftwareVersion>> {
            let bytes = match fs::read(self.attempt()) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            };
            let attempt: Attempt = serde_json::from_slice(&bytes)?;
            let version = attempt.version.parse().map_err(invalid)?;
            Ok(Some(version))
        };
        read().unwrap_or_else(|error| {
            tracing::warn!(%error, "cannot read the attempted Tray app update; deleting it");
            self.forget_attempt();
            None
        })
    }

    /// Deletes the record of the attempt. Failures are logged.
    pub fn forget_attempt(&self) {
        let attempt = self.attempt();
        remove_logged(&partial(&attempt));
        remove_logged(&attempt);
    }

    fn read_sidecar(&self) -> io::Result<Option<Release>> {
        let bytes = match fs::read(self.sidecar()) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let manifest = serde_json::from_slice(&bytes)?;
        Release::from_manifest(manifest).map(Some).map_err(invalid)
    }
}

/// Runs `work` on a blocking thread.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}

fn invalid(error: impl std::error::Error + Send + Sync + 'static) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

/// The file `path` is written to before it is renamed to `path`.
fn partial(path: &Path) -> PathBuf {
    path.with_extension("part")
}

/// Writes `bytes` to a temporary file next to `path`, then renames it, so
/// `path` holds either all of them or what it held before.
fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let partial = partial(path);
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

fn remove_logged(path: &Path) {
    if let Err(error) = remove(path) {
        tracing::warn!(%error, path = %path.display(), "cannot delete a Tray app update file");
    }
}

#[cfg(test)]
pub(super) mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    pub const ATTEMPT_FILE: &str = ATTEMPT;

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

        /// Opens the sidecar so that it can be read but not deleted while
        /// the returned file is open. (Not sharing reading either would make
        /// the update unreadable, so nothing pending: no deletion would be
        /// tried.)
        pub fn hold_sidecar(&self) -> fs::File {
            const FILE_SHARE_READ: u32 = 1;
            fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(self.0.join(SIDECAR))
                .unwrap()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub fn release(version: SoftwareVersion) -> Release {
        Release::from_manifest(
            serde_json::json!({ "version": version.to_string(), "platforms": {} }),
        )
        .unwrap()
    }

    const NEWER: SoftwareVersion = SoftwareVersion::new(0, 3, 0);

    async fn stored(folder: &Folder) -> PendingStore {
        let store = folder.store();
        store
            .store(release(NEWER), b"installer".to_vec())
            .await
            .unwrap();
        store
    }

    #[tokio::test]
    async fn a_stored_update_is_pending() {
        let folder = Folder::new("stored");
        let store = stored(&folder).await;
        assert_eq!(store.load(), Some(release(NEWER)));
        assert_eq!(folder.files(), [INSTALLER, SIDECAR]);
    }

    #[tokio::test]
    async fn the_sidecar_is_the_manifest_whose_version_names_the_update() {
        let folder = Folder::new("manifest");
        let store = folder.store();
        let manifest = serde_json::json!({ "version": "v0.3.0", "notes": "", "platforms": {} });
        let tagged = Release::from_manifest(manifest.clone()).unwrap();
        assert_eq!(tagged.version(), NEWER);
        store
            .store(tagged.clone(), b"installer".to_vec())
            .await
            .unwrap();
        let sidecar: serde_json::Value =
            serde_json::from_slice(&fs::read(folder.0.join(SIDECAR)).unwrap()).unwrap();
        assert_eq!(sidecar, manifest);
        assert_eq!(store.load(), Some(tagged));
    }

    #[tokio::test]
    async fn nothing_is_pending_in_a_new_folder() {
        let folder = Folder::new("new");
        assert_eq!(folder.store().load(), None);
        assert_eq!(folder.store().take().await.unwrap(), None);
        assert_eq!(folder.store().attempted(), None);
    }

    #[tokio::test]
    async fn taking_the_update_deletes_both_files_and_records_the_attempt() {
        let folder = Folder::new("take");
        let store = stored(&folder).await;
        assert_eq!(
            store.take().await.unwrap(),
            Some((release(NEWER), b"installer".to_vec()))
        );
        assert_eq!(folder.files(), [ATTEMPT]);
        assert_eq!(store.load(), None);
        assert_eq!(store.attempted(), Some(NEWER));
    }

    #[tokio::test]
    async fn an_update_whose_sidecar_cannot_be_deleted_is_not_taken() {
        let folder = Folder::new("held");
        let store = stored(&folder).await;
        let held = folder.hold_sidecar();
        // Installing it could repeat at every start: the sidecar would still
        // name it.
        assert!(store.take().await.is_err());
        assert_eq!(store.attempted(), None);
        drop(held);
    }

    #[tokio::test]
    async fn a_forgotten_attempt_is_gone() {
        let folder = Folder::new("forget");
        let store = stored(&folder).await;
        store.take().await.unwrap();
        store.forget_attempt();
        assert_eq!(store.attempted(), None);
        assert!(folder.files().is_empty());
        // Forgetting nothing is fine too.
        store.forget_attempt();
    }

    #[test]
    fn an_unreadable_attempt_is_deleted() {
        let folder = Folder::new("bad-attempt");
        fs::create_dir_all(&folder.0).unwrap();
        for bytes in [&b"{ not json"[..], br#"{ "version": "0.3.0-beta" }"#] {
            fs::write(folder.0.join(ATTEMPT), bytes).unwrap();
            assert_eq!(folder.store().attempted(), None);
            assert!(folder.files().is_empty());
        }
    }

    #[tokio::test]
    async fn a_discarded_update_is_gone_and_the_attempt_stays() {
        let folder = Folder::new("discard");
        let store = stored(&folder).await;
        store.take().await.unwrap();
        store
            .store(release(NEWER), b"installer".to_vec())
            .await
            .unwrap();
        store.discard();
        assert_eq!(folder.files(), [ATTEMPT]);
        // Discarding nothing is fine too.
        store.discard();
    }

    #[test]
    fn discarding_deletes_partial_writes_too() {
        let folder = Folder::new("discard-parts");
        let store = folder.store();
        fs::create_dir_all(&folder.0).unwrap();
        fs::write(partial(&store.installer()), b"half an installer").unwrap();
        fs::write(partial(&store.sidecar()), b"{").unwrap();
        store.discard();
        assert!(folder.files().is_empty());
    }

    #[test]
    fn loading_with_nothing_pending_deletes_partial_writes() {
        let folder = Folder::new("load-parts");
        let store = folder.store();
        fs::create_dir_all(&folder.0).unwrap();
        fs::write(partial(&store.installer()), b"half an installer").unwrap();
        assert_eq!(store.load(), None);
        assert!(folder.files().is_empty());
    }

    #[tokio::test]
    async fn a_new_update_replaces_the_pending_one() {
        let folder = Folder::new("replace");
        let store = folder.store();
        store.store(release(NEWER), b"old".to_vec()).await.unwrap();
        let newest = SoftwareVersion::new(0, 4, 0);
        store.store(release(newest), b"new".to_vec()).await.unwrap();
        assert_eq!(
            store.take().await.unwrap(),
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

    #[tokio::test]
    async fn a_sidecar_without_an_installer_is_deleted() {
        let folder = Folder::new("no-installer");
        let store = stored(&folder).await;
        fs::remove_file(folder.0.join(INSTALLER)).unwrap();
        assert_eq!(store.load(), None);
        assert!(folder.files().is_empty());
    }

    #[tokio::test]
    async fn an_unreadable_sidecar_deletes_the_update() {
        let folder = Folder::new("unreadable");
        let store = folder.store();
        for sidecar in [
            &b"{ not json"[..],
            br#"{ "version": "0.3.0-beta" }"#,
            br#"{ "platforms": {} }"#,
        ] {
            store
                .store(release(NEWER), b"installer".to_vec())
                .await
                .unwrap();
            fs::write(folder.0.join(SIDECAR), sidecar).unwrap();
            assert_eq!(store.load(), None);
            assert!(folder.files().is_empty());
        }
    }
}
