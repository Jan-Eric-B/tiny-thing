//! One Tray app connection's side of a Device update: the parts as they
//! arrive (over the update channel or in a session), written to the staging
//! folder and hashed off the Device daemon's thread.

use super::{AppUpdates, Staged, blocking, remove_staged};
use app_package::{Verifier, VerifyError};
use protocol::{DeviceStatus, OsUpdateState, PackageHead, RefusedReason, UpdateChunk, UpdatePart};
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use tokio::sync::watch;

/// The Device updates of one Tray app connection. A Begin abandons a
/// transfer under way, and so does dropping this (the connection ended):
/// its staged file is removed.
#[derive(Debug)]
pub(crate) struct UpdateReceiver {
    updates: Option<AppUpdates>,
    status: watch::Sender<DeviceStatus>,
    transfer: Transfer,
}

#[derive(Debug)]
enum Transfer {
    /// Nothing begun: a chunk or an End is out of order.
    None,
    Receiving(Box<Receiving>),
    /// The transfer was refused: its remaining parts are dropped quietly.
    Refused,
}

impl UpdateReceiver {
    /// Without `updates` every App update is refused as unsupported.
    pub(crate) fn new(updates: Option<AppUpdates>, status: watch::Sender<DeviceStatus>) -> Self {
        Self {
            updates,
            status,
            transfer: Transfer::None,
        }
    }

    pub(crate) async fn on_part(&mut self, part: UpdatePart) {
        match part {
            UpdatePart::BeginApp(head) => {
                self.transfer = Transfer::None;
                self.begin_app(head).await;
            }
            UpdatePart::BeginOs(_) => {
                self.transfer = Transfer::Refused;
                tracing::warn!("OS update refused: not supported yet");
                self.status.send_if_modified(|status| {
                    let refused = OsUpdateState::Refused {
                        reason: RefusedReason::Unsupported,
                    };
                    let changed = status.update.os_update != refused;
                    status.update.os_update = refused;
                    changed
                });
            }
            UpdatePart::Chunk(chunk) => match &mut self.transfer {
                Transfer::None => self.refuse(RefusedReason::OutOfOrder),
                Transfer::Refused => {}
                Transfer::Receiving(receiving) => {
                    if let Err(reason) = receiving.write(chunk).await {
                        self.refuse(reason);
                    }
                }
            },
            UpdatePart::End => match std::mem::replace(&mut self.transfer, Transfer::None) {
                Transfer::None => self.refuse(RefusedReason::OutOfOrder),
                Transfer::Refused => {}
                Transfer::Receiving(receiving) => {
                    let updates = receiving.updates.clone();
                    match (*receiving).finish().await {
                        Ok(staged) => {
                            if let Err((staged, reason)) = updates.received(staged) {
                                let _ = blocking(move || remove_staged(&staged.path)).await;
                                self.refuse(reason);
                            }
                        }
                        Err(reason) => self.refuse(reason),
                    }
                }
            },
        }
    }

    async fn begin_app(&mut self, head: PackageHead) {
        let Some(updates) = self.updates.clone() else {
            self.refuse(RefusedReason::Unsupported);
            return;
        };
        let begun = match updates.begin(head.as_bytes()) {
            Ok(begun) => begun,
            Err(reason) => {
                self.refuse(reason);
                return;
            }
        };
        let dir = updates.dir().clone();
        let mut receiving = Receiving {
            updates,
            generation: begun.generation,
            path: None,
            file: None,
            verifier: Some(begun.verifier),
        };
        match blocking(move || dir.new_staging_file()).await {
            Ok(Ok((path, file))) => {
                receiving.path = Some(path);
                receiving.file = Some(file);
                self.transfer = Transfer::Receiving(Box::new(receiving));
            }
            Ok(Err(error)) | Err(error) => {
                tracing::error!(%error, "cannot stage a Device app");
                drop(receiving);
                self.refuse(RefusedReason::Storage);
            }
        }
    }

    /// Refuses the transfer under way (its staged file is removed first) or
    /// the part that came without one.
    fn refuse(&mut self, reason: RefusedReason) {
        self.transfer = Transfer::Refused;
        match &self.updates {
            Some(updates) => updates.refuse(reason),
            None => {
                tracing::warn!(?reason, "App update refused");
                self.status.send_if_modified(|status| {
                    let refused = protocol::AppUpdateState::Refused { reason };
                    let changed = status.update.app_update != refused;
                    status.update.app_update = refused;
                    changed
                });
            }
        }
    }
}

/// A package arriving into its staged file.
#[derive(Debug)]
struct Receiving {
    updates: AppUpdates,
    generation: u64,
    /// `None` once handed over.
    path: Option<PathBuf>,
    /// Away while a chunk is written.
    file: Option<File>,
    /// Away while a chunk is hashed.
    verifier: Option<Verifier>,
}

impl Receiving {
    /// Hashes and writes `chunk`, off the Device daemon's thread.
    async fn write(&mut self, chunk: UpdateChunk) -> Result<(), RefusedReason> {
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

    /// Checks the length and hash, syncs and closes the file and hands it
    /// over. On a
    /// refusal the staged file is removed (dropped).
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

fn refused_for(error: &VerifyError) -> RefusedReason {
    super::refused_for(error)
}
