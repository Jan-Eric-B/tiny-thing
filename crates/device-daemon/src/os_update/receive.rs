//! One Tray app connection's side of an OS update: after the Begin's
//! checks, `before_writing`, then the payload as it arrives, split per image
//! ([`Pieces`](os_package::Pieces)) and streamed straight into the inactive
//! Slot's partitions, hashed and written off the Device daemon's thread. At
//! the End the boot partition's tail is zeroed and both are flushed, and the
//! runner takes over. A part that fails refuses the transfer, which the
//! status shows ([`Receiving`] reports it).

use super::slots::{Inactive, PartitionWriter, SlotPart};
use super::steps;
use super::updates::{OsUpdates, Written, refused_for};
use crate::app_update::blocking;
use crate::update_kinds;
use os_package::{OsPart, OsVerifier};
use protocol::{
    DeviceStatus, OsUpdateState, PackageHead, PackageIdentity, RefusedReason, UpdateChunk,
};
use std::io;
use std::sync::PoisonError;
use tokio::sync::watch;

/// Begins an OS update: the Begin is answered by [`OsUpdates::begin`]; then
/// the boot environment is made to boot the booted Slot whatever happens and
/// to name no package for the inactive one (`steps::before_writing`), and its
/// partitions are opened. `None` when it was refused: at the Begin, or after
/// the answer when the partitions cannot be opened, or once the runner has
/// applied a `before_writing` that failed again (also when this connection
/// is gone by then).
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
    let (slot, os) = (begun.slot, begun.os);
    let verifier = begun.verifier;
    let opening = updates.clone();
    let opened = blocking(move || -> Result<Streams, NotReady> {
        if let Err(error) = opening.take_step(|history| steps::before_writing(history, slot)) {
            // Here, not in the connection's task: dropped meanwhile, it would
            // leave the step undone.
            opening.before_writing_failed(slot, os);
            return Err(NotReady::Step(error));
        }
        let _writing = opening
            .inner
            .writing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let slots = &opening.inner.slots;
        let writer = |part| slots.writer(part, slot).map_err(NotReady::Partitions);
        Ok(Streams {
            verifier,
            boot: writer(SlotPart::Boot)?,
            root: writer(SlotPart::Root)?,
        })
    })
    .await
    .unwrap_or_else(|error| Err(NotReady::Partitions(error)));
    match opened {
        Ok(streams) => {
            receiving.streams = Some(Box::new(streams));
            Some(receiving)
        }
        Err(NotReady::Step(error)) => {
            tracing::error!(%error, slot = %slot.slot(), "cannot have the booted Slot boot whatever happens; applying it again");
            None
        }
        Err(NotReady::Partitions(error)) => {
            tracing::error!(%error, slot = %slot.slot(), "cannot open the inactive Slot's partitions");
            receiving.refuse(RefusedReason::Storage);
            None
        }
    }
}

/// Answers a BeginOs on a Device daemon without OS updates: refused as
/// unsupported.
pub(crate) fn refuse_unsupported(status: &watch::Sender<DeviceStatus>) {
    tracing::warn!("OS update refused: no OS updates on this Device");
    update_kinds::answer_begin(status, |status| {
        status.os_update = OsUpdateState::Refused {
            reason: RefusedReason::Unsupported,
            os: None,
        };
    });
}

/// Why the inactive Slot is not ready for a transfer.
#[derive(Debug)]
enum NotReady {
    /// `before_writing` failed; the runner applies it again
    /// ([`OsUpdates::before_writing_failed`]) and then refuses the transfer.
    Step(io::Error),
    /// The partitions cannot be opened.
    Partitions(io::Error),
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
    /// Checks `chunk` and writes each image's piece of it into its
    /// partition, off the Device daemon's thread. A chunk that fails refuses
    /// the transfer: drop it then.
    pub(crate) async fn write(&mut self, chunk: UpdateChunk) -> Result<(), Refused> {
        let written = self.write_chunk(chunk).await;
        written.map_err(|reason| self.refuse(reason))
    }

    async fn write_chunk(&mut self, chunk: UpdateChunk) -> Result<(), RefusedReason> {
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
    /// image, flushes both partitions and hands the package to the runner;
    /// or refuses the transfer.
    pub(crate) async fn end(mut self) {
        if let Err(reason) = self.hand_over().await {
            self.refuse(reason);
        }
    }

    async fn hand_over(&mut self) -> Result<(), RefusedReason> {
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

    /// Reports the transfer refused for `reason`.
    fn refuse(&self, reason: RefusedReason) -> Refused {
        self.updates.refuse(reason, Some(self.os));
        Refused
    }
}

/// A transfer was refused; the status says why.
#[derive(Debug)]
pub(crate) struct Refused;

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
