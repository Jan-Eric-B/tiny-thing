//! The one task that gets OS updates ready at start and takes every package
//! written whole the rest of its way: read back, switch, reboot. It
//! publishes how far it is ([`Phase`]) and the OS fields of the Device
//! status.

use super::rebooter::Rebooter;
use super::slots::{Booted, SlotPart};
use super::steps;
use super::updates::{OsUpdates, Phase, Written, identity_of};
use crate::app_update::{blocking, until_done};
use os_package::PartitionSizes;
use protocol::RefusedReason;
use std::io;
use std::sync::Arc;
use tokio::sync::mpsc;

/// The runner of OS updates ([module docs](self)).
#[derive(Debug)]
pub(crate) struct Runner {
    updates: OsUpdates,
    rebooter: Arc<dyn Rebooter>,
    written: mpsc::UnboundedReceiver<Written>,
}

/// Why a package written whole is not switched to.
#[derive(Debug)]
enum ReadBack {
    /// What the partitions hold is not the package.
    Differs(&'static str),
    /// They cannot be read.
    Failed(io::Error),
}

impl Runner {
    pub(super) fn new(
        updates: OsUpdates,
        rebooter: Arc<dyn Rebooter>,
        written: mpsc::UnboundedReceiver<Written>,
    ) -> Self {
        Self {
            updates,
            rebooter,
            written,
        }
    }

    /// Gets ready, then installs what arrives, for as long as the Device
    /// daemon runs.
    pub(crate) async fn run(mut self) {
        if !self.open().await {
            return;
        }
        while let Some(written) = self.written.recv().await {
            self.install(written).await;
        }
    }

    /// Finds the booted Slot and the inactive Slot's partition sizes, and
    /// reads the history (again after a wait while it cannot be read). A
    /// Slot that cannot be told, or partitions that cannot be opened, refuse
    /// every OS update for the rest of the run: neither changes before a
    /// reboot. `false` then.
    ///
    /// At every start, before Begins are let in, ticket 14's P4b adds here:
    /// read the boot environment, `after_boot` and its change, then act on
    /// its `Boot` (publish `Phase::Trial` or reboot for
    /// `Phase::RebootPending`).
    async fn open(&mut self) -> bool {
        let updates = self.updates.clone();
        let found = blocking(move || {
            let slots = &updates.inner.slots;
            let booted = slots.booted().ok_or_else(|| {
                io::Error::other("the kernel command line and the mounted root name no one Slot")
            })?;
            let inactive = booted.inactive();
            let sizes = PartitionSizes {
                boot: slots.capacity(SlotPart::Boot, inactive)?,
                root: slots.capacity(SlotPart::Root, inactive)?,
            };
            Ok::<_, io::Error>((booted, sizes))
        })
        .await
        .and_then(|found| found);
        let (booted, sizes) = match found {
            Ok(found) => found,
            Err(error) => {
                tracing::error!(%error, "cannot tell the Slots apart; refusing OS updates");
                self.updates.publish(|gate| gate.phase = Phase::Unavailable);
                return false;
            }
        };
        let history = until_done("cannot read the OS update history", || {
            let updates = self.updates.clone();
            async move { blocking(move || updates.load_history()).await? }
        })
        .await;
        tracing::info!(slot = %booted.slot(), ?history, "OS updates ready");
        self.updates.set_status(|status| {
            status.slot = Some(booted.slot());
            status.os_update = history.outcome.status();
        });
        self.ready(booted, sizes, Phase::Idle);
        true
    }

    fn ready(&self, booted: Booted, sizes: PartitionSizes, phase: Phase) {
        self.updates.publish(|gate| {
            gate.booted = Some(booted);
            gate.sizes = Some(sizes);
            gate.phase = phase;
        });
    }

    /// Reads `written` back from the storage; switches to it if it is the
    /// package, and reboots. Refused as damaged (or a storage failure) and
    /// Idle again if not.
    async fn install(&mut self, written: Written) {
        let os = identity_of(&written.manifest);
        if let Err(failure) = self.read_back(&written).await {
            let reason = match failure {
                ReadBack::Differs(what) => {
                    tracing::error!(what, ?os, "the OS update reads back differently");
                    RefusedReason::Damaged
                }
                ReadBack::Failed(error) => {
                    tracing::error!(%error, ?os, "cannot read the OS update back");
                    RefusedReason::Storage
                }
            };
            self.updates.publish(|gate| gate.phase = Phase::Idle);
            self.updates.refuse(reason, Some(os));
            return;
        }
        let slot = written.slot;
        // The history may be saved and the boot environment not, or written
        // in part: the same change again finishes it (`Change::apply`).
        let history = until_done("cannot switch Slots", || {
            let updates = self.updates.clone();
            async move {
                blocking(move || updates.take_step(|history| steps::switch(history, slot, os)))
                    .await?
            }
        })
        .await;
        tracing::info!(?os, slot = %slot.slot(), "switched Slots; rebooting");
        self.updates
            .publish(|gate| gate.phase = Phase::RebootPending);
        self.updates
            .set_status(|status| status.os_update = history.outcome.status());
        self.reboot().await;
    }

    /// Reboots, again after a wait until the reboot starts.
    pub(crate) async fn reboot(&self) {
        until_done("cannot reboot", || {
            let rebooter = Arc::clone(&self.rebooter);
            async move { blocking(move || rebooter.reboot()).await? }
        })
        .await;
    }

    /// Whether the inactive Slot holds `written`: each image's hash read
    /// from the storage, and zeros after the boot image to its partition's
    /// end.
    async fn read_back(&self, written: &Written) -> Result<(), ReadBack> {
        let updates = self.updates.clone();
        let manifest = written.manifest.clone();
        let slot = written.slot;
        blocking(move || {
            let slots = &updates.inner.slots;
            let boot = slots
                .read_back(SlotPart::Boot, slot, manifest.boot.len)
                .map_err(ReadBack::Failed)?;
            if boot != manifest.boot.sha256 {
                return Err(ReadBack::Differs("boot image"));
            }
            if !slots
                .tail_is_zero(SlotPart::Boot, slot, manifest.boot.len)
                .map_err(ReadBack::Failed)?
            {
                return Err(ReadBack::Differs("boot partition after the image"));
            }
            let root = slots
                .read_back(SlotPart::Root, slot, manifest.root.len)
                .map_err(ReadBack::Failed)?;
            if root != manifest.root.sha256 {
                return Err(ReadBack::Differs("root image"));
            }
            Ok(())
        })
        .await
        .map_err(ReadBack::Failed)?
    }
}
