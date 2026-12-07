//! One Tray app connection's side of an OS update: after the Begin's
//! checks, `before_writing`, then the payload as it arrives, split per image
//! ([`Pieces`](os_package::Pieces)) and streamed straight into the inactive
//! Slot's partitions, hashed and written off the Device daemon's thread. At
//! the End the boot partition's tail is zeroed and both are flushed, and the
//! runner takes over.

use super::slots::{Inactive, PartitionWriter, SlotPart};
use super::steps;
use super::updates::{OsUpdates, Written, refused_for};
use crate::app_update::blocking;
use os_package::{OsPart, OsVerifier};
use protocol::{PackageHead, PackageIdentity, RefusedReason, UpdateChunk};
use std::io;
use std::sync::PoisonError;

/// Begins an OS update: the Begin is answered by [`OsUpdates::begin`]; then
/// the boot environment is made to boot the booted Slot whatever happens and
/// to name no package for the inactive one (`steps::before_writing`), and its
/// partitions are opened. Either failing refuses the transfer after the
/// answer. `None` when it was refused.
pub(crate) async fn begin(updates: &OsUpdates, head: &PackageHead) -> Option<Receiving> {
    let begun = updates.begin(head.as_bytes())?;
    let mut receiving = Receiving {
        updates: updates.clone(),
        os: begun.os,
        slot: begun.slot,
        generation: begun.generation,
        streams: None,
        handed_over: false,
    };
    let slot = begun.slot;
    let verifier = begun.verifier;
    let opening = updates.clone();
    let opened = blocking(move || -> io::Result<Streams> {
        opening.take_step(|history| steps::before_writing(history, slot))?;
        let _writing = opening
            .inner
            .writing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let slots = &opening.inner.slots;
        Ok(Streams {
            verifier,
            boot: slots.writer(SlotPart::Boot, slot)?,
            root: slots.writer(SlotPart::Root, slot)?,
        })
    })
    .await;
    match opened {
        Ok(Ok(streams)) => {
            receiving.streams = Some(Box::new(streams));
            Some(receiving)
        }
        Ok(Err(error)) | Err(error) => {
            tracing::error!(%error, slot = %slot.slot(), "cannot get the inactive Slot ready");
            let os = receiving.os;
            drop(receiving);
            updates.refuse(RefusedReason::Storage, Some(os));
            None
        }
    }
}

/// A package arriving into the inactive Slot. Dropped before its End, it is
/// abandoned: the Slot keeps what was written (it names no package, and the
/// booted Slot stays the one that boots), and the status leaves Receiving.
#[derive(Debug)]
pub(crate) struct Receiving {
    updates: OsUpdates,
    os: PackageIdentity,
    slot: Inactive,
    generation: u64,
    /// Away while a chunk is written.
    streams: Option<Box<Streams>>,
    handed_over: bool,
}

/// The check of the payload and the two partitions it goes into.
#[derive(Debug)]
struct Streams {
    verifier: OsVerifier,
    boot: PartitionWriter,
    root: PartitionWriter,
}

impl Receiving {
    /// The package arriving, as its checked head names it.
    pub(crate) fn os(&self) -> PackageIdentity {
        self.os
    }

    /// Checks `chunk` and writes each image's piece of it into its
    /// partition, off the Device daemon's thread.
    pub(crate) async fn write(&mut self, chunk: UpdateChunk) -> Result<(), RefusedReason> {
        let mut streams = self.streams.take().ok_or(RefusedReason::Storage)?;
        let writing = self.updates.inner.writing.clone();
        let (streams, result) = blocking(move || {
            let _writing = writing.lock().unwrap_or_else(PoisonError::into_inner);
            let result = streams.write(chunk.as_bytes());
            (streams, result)
        })
        .await
        .map_err(|_| RefusedReason::Storage)?;
        self.streams = Some(streams);
        result
    }

    /// The End: checks the payload, zeroes the boot partition after the boot
    /// image, flushes both partitions and hands the package to the runner.
    pub(crate) async fn end(mut self) -> Result<(), RefusedReason> {
        let streams = self.streams.take().ok_or(RefusedReason::Storage)?;
        let writing = self.updates.inner.writing.clone();
        let manifest = blocking(move || {
            let _writing = writing.lock().unwrap_or_else(PoisonError::into_inner);
            streams.finish()
        })
        .await
        .map_err(|_| RefusedReason::Storage)??;
        self.handed_over = true;
        self.updates.written(Written {
            manifest,
            slot: self.slot,
        })
    }
}

impl Streams {
    fn write(&mut self, chunk: &[u8]) -> Result<(), RefusedReason> {
        let pieces = self
            .verifier
            .update(chunk)
            .map_err(|error| refused_for(&error))?;
        for (part, bytes) in pieces {
            let writer = match part {
                OsPart::Boot => &mut self.boot,
                OsPart::Root => &mut self.root,
            };
            writer.write(bytes).map_err(|error| storage(&error, part))?;
        }
        Ok(())
    }

    fn finish(self) -> Result<os_package::OsManifest, RefusedReason> {
        let Self {
            verifier,
            mut boot,
            root,
        } = self;
        let manifest = verifier.finish().map_err(|error| refused_for(&error))?;
        boot.zero_tail()
            .map_err(|error| storage(&error, OsPart::Boot))?;
        boot.finish()
            .map_err(|error| storage(&error, OsPart::Boot))?;
        root.finish()
            .map_err(|error| storage(&error, OsPart::Root))?;
        Ok(manifest)
    }
}

fn storage(error: &io::Error, part: OsPart) -> RefusedReason {
    tracing::error!(%error, %part, "cannot write an OS update's image");
    RefusedReason::Storage
}

impl Drop for Receiving {
    /// Abandoned: the status leaves Receiving.
    fn drop(&mut self) {
        if !self.handed_over {
            self.updates.abandon(self.generation);
        }
    }
}
