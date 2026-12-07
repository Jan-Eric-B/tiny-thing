//! One Tray app connection's side of an App update: the package as it
//! arrives (over the update channel or in a session), written to the staging
//! folder and hashed off the Device daemon's thread.

use super::{AppUpdates, Staged, blocking, identity_of, refused_for, remove_staged};
use app_package::Verifier;
use protocol::{PackageHead, PackageIdentity, RefusedReason, UpdateChunk};
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;

/// Begins an App update: the Begin is answered by [`AppUpdates::begin`]; a
/// staged file that cannot be made refuses the transfer after that. `None`
/// when it was refused.
pub(crate) async fn begin(updates: &AppUpdates, head: &PackageHead) -> Option<Receiving> {
    let begun = updates.begin(head.as_bytes())?;
    let dir = begun.dir;
    let app = identity_of(begun.verifier.manifest());
    let mut receiving = Receiving {
        updates: updates.clone(),
        app,
        generation: begun.generation,
        path: None,
        file: None,
        verifier: Some(begun.verifier),
    };
    match blocking(move || dir.new_staging_file()).await {
        Ok(Ok((path, file))) => {
            receiving.path = Some(path);
            receiving.file = Some(file);
            Some(receiving)
        }
        Ok(Err(error)) | Err(error) => {
            tracing::error!(%error, "cannot stage a Device app");
            drop(receiving);
            updates.refuse(RefusedReason::Storage, Some(app));
            None
        }
    }
}

/// A package arriving into its staged file. Dropped before its End, it is
/// abandoned: the staged file goes.
#[derive(Debug)]
pub(crate) struct Receiving {
    updates: AppUpdates,
    /// The package arriving, as its checked head names it.
    app: PackageIdentity,
    generation: u64,
    /// `None` once handed over.
    path: Option<PathBuf>,
    /// Away while a chunk is written.
    file: Option<File>,
    /// Away while a chunk is hashed.
    verifier: Option<Verifier>,
}

impl Receiving {
    /// The package arriving, as its checked head names it.
    pub(crate) fn app(&self) -> PackageIdentity {
        self.app
    }

    /// Hashes and writes `chunk`, off the Device daemon's thread.
    pub(crate) async fn write(&mut self, chunk: UpdateChunk) -> Result<(), RefusedReason> {
        let (Some(mut file), Some(mut verifier)) = (self.file.take(), self.verifier.take()) else {
            return Err(RefusedReason::Storage);
        };
        let (file, verifier, result) = blocking(move || {
            let result = verifier
                .update(chunk.as_bytes())
                .map_err(|error| refused_for(&error))
                .and_then(|()| {
                    file.write_all(chunk.as_bytes()).map_err(|error| {
                        tracing::error!(%error, "cannot write a staged Device app");
                        RefusedReason::Storage
                    })
                });
            (file, verifier, result)
        })
        .await
        .map_err(|_| RefusedReason::Storage)?;
        self.file = Some(file);
        self.verifier = Some(verifier);
        result
    }

    /// The End: checks the package and hands it to the runner. On a refusal
    /// the staged file is removed.
    pub(crate) async fn end(self) -> Result<(), RefusedReason> {
        let updates = self.updates.clone();
        let staged = self.finish().await?;
        if let Err((staged, reason)) = updates.received(staged) {
            let _ = blocking(move || remove_staged(&staged.path)).await;
            return Err(reason);
        }
        Ok(())
    }

    /// Checks the length and hash, syncs and closes the file and hands it
    /// over. On a refusal the staged file is removed (dropped).
    async fn finish(mut self) -> Result<Staged, RefusedReason> {
        let (Some(file), Some(verifier)) = (self.file.take(), self.verifier.take()) else {
            return Err(RefusedReason::Storage);
        };
        let manifest = blocking(move || {
            let manifest = verifier.finish().map_err(|error| refused_for(&error))?;
            // On the disk before anything links to it.
            file.sync_all().map_err(|error| {
                tracing::error!(%error, "cannot sync a staged Device app");
                RefusedReason::Storage
            })?;
            Ok::<_, RefusedReason>(manifest)
        })
        .await
        .map_err(|_| RefusedReason::Storage)??;
        let path = self.path.take().ok_or(RefusedReason::Storage)?;
        Ok(Staged { path, manifest })
    }
}

impl Drop for Receiving {
    /// Abandoned: the staged file goes, and the status leaves Receiving.
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let file = self.file.take();
            let remove = move || {
                drop(file);
                remove_staged(&path);
            };
            match tokio::runtime::Handle::try_current() {
                Ok(runtime) => drop(runtime.spawn_blocking(remove)),
                Err(_) => remove(),
            }
            self.updates.abandon(self.generation);
        }
    }
}
