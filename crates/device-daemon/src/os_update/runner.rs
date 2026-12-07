//! The one task that decides at every start what the boot is, runs the
//! Confirm of a Slot on trial, and takes every package written whole the rest
//! of its way: read back, switch, reboot. It publishes how far it is
//! ([`Phase`]) and the OS fields of the Device status.
//!
//! The order at start is the module's (see [`os_update`](super)): the Device
//! app's links followed first (by the Device daemon, [`Start`]), then any
//! restart of the Device app (App updates getting ready), then the boot
//! decided ([`after_boot`]) and its change applied, and only then acted on.

use super::after_boot::{Boot, after_boot};
use super::boot_vars::BootVars;
use super::confirm::{ConfirmRule, Verdict};
use super::history::{OsHistory, OsImages};
use super::os_release;
use super::rebooter::Rebooter;
use super::slots::{Booted, SlotDevices, SlotPart};
use super::steps::{self, OnTrial};
use super::updates::{OsUpdates, Phase, Written, identity_of};
use crate::app_update::health::CurrentLink;
use crate::app_update::{AppUpdates, LinkEvent, TrialEvent, blocking, until_done};
use os_package::PartitionSizes;
use protocol::{OsIdentity, RefusedReason, RollbackReason, Sha256Hash, Slot};
use std::io;
use std::sync::Arc;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::{broadcast, mpsc};
use tokio::time::Instant;

/// The runner of OS updates ([module docs](self)).
#[derive(Debug)]
pub(crate) struct Runner {
    updates: OsUpdates,
    rebooter: Arc<dyn Rebooter>,
    written: mpsc::UnboundedReceiver<Written>,
}

/// What the Device daemon hands the runner when it starts.
#[derive(Debug)]
pub(crate) struct Start {
    /// The Device app's link open when the Device daemon started, and every
    /// event after it ([`AppHealth::follow`](crate::app_update::AppHealth::follow)),
    /// taken before anything at start could restart the Device app.
    pub(crate) current: Option<CurrentLink>,
    pub(crate) events: broadcast::Receiver<LinkEvent>,
    /// App updates, whose getting ready may restart the Device app.
    pub(crate) app_updates: AppUpdates,
}

/// Why a Slot does not hold a package.
#[derive(Debug)]
enum ReadBack {
    /// What the partitions hold is not the package.
    Differs(&'static str),
    /// They cannot be read.
    Failed(io::Error),
}

/// What the start decided, and applied.
#[derive(Debug)]
struct Decided {
    boot: Boot,
    history: OsHistory,
    /// The package that wrote the booted Slot, as the boot environment names
    /// it from now on (`tt_os_<slot>`); `None` after a Flash.
    os_sha256: Option<Sha256Hash>,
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

    /// Gets ready (and runs the Confirm of a Slot on trial), then installs
    /// what arrives, for as long as the Device daemon runs.
    pub(crate) async fn run(mut self, start: Start) {
        let Start {
            current,
            mut events,
            app_updates,
        } = start;
        // A restart of the Device app at start comes first: the link open
        // before it, and what it reported, belong to the Device app stopped.
        // Dropped at once: the restarted one cannot have linked yet
        // (`systemctl --no-block` returns long before), and its link comes
        // through `events`.
        let current = if app_updates.restarted_at_start().await {
            while !matches!(
                events.try_recv(),
                Err(TryRecvError::Empty | TryRecvError::Closed)
            ) {}
            None
        } else {
            current
        };
        let Some(boot) = self.open().await else {
            return;
        };
        match boot {
            Boot::Trial(trial) => self.confirm(trial, current, events).await,
            Boot::RebootPending(_) => self.reboot().await,
            Boot::Kept(_) | Boot::Unknown => drop(events),
        }
        while let Some(written) = self.written.recv().await {
            self.install(written).await;
        }
    }

    /// Finds the booted Slot and the inactive Slot's partition sizes, reads
    /// the history, decides the boot ([`after_boot`]) and applies its
    /// change, each again after a wait while it fails; then publishes the
    /// OS fields of the status at once (the `os` never shows before the
    /// boot is decided) and the phase. A Slot that cannot be told, or
    /// partitions that cannot be opened, refuse every OS update for the rest
    /// of the run: neither changes before a reboot. `None` then.
    async fn open(&mut self) -> Option<Boot> {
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
            let version = os_release::version(&updates.inner.os_release);
            Ok::<_, io::Error>((booted, sizes, version))
        })
        .await
        .and_then(|found| found);
        let (booted, sizes, version) = match found {
            Ok(found) => found,
            Err(error) => {
                tracing::error!(%error, "cannot tell the Slots apart");
                self.unknown();
                return None;
            }
        };
        until_done("cannot read the OS update history", || {
            let updates = self.updates.clone();
            async move { blocking(move || updates.load_history()).await? }
        })
        .await;
        let decided = until_done("cannot decide the boot", || {
            let updates = self.updates.clone();
            async move { blocking(move || decide(&updates, booted)).await? }
        })
        .await;
        tracing::info!(slot = %booted.slot(), boot = ?decided.boot, history = ?decided.history, "OS updates ready");
        let os = version.map(|version| OsIdentity {
            version,
            sha256: decided.os_sha256,
        });
        self.updates.set_status(|status| {
            status.slot = Some(booted.slot());
            status.os = os;
            status.os_update = decided.history.outcome.status();
        });
        let phase = match decided.boot {
            Boot::Kept(_) => Phase::Idle,
            Boot::Trial(_) => Phase::Trial,
            Boot::RebootPending(_) => Phase::RebootPending,
            Boot::Unknown => {
                self.unknown();
                return None;
            }
        };
        self.ready(booted, sizes, phase);
        Some(decided.boot)
    }

    /// Which Slot booted cannot be told: nothing may be changed.
    fn unknown(&self) {
        tracing::error!(
            "which Slot booted cannot be told: OS updates are refused, nothing is Confirmed, and the booted Slot's tries are not kept fresh, so U-Boot switches Slots after three boots"
        );
        self.updates.publish(|gate| gate.phase = Phase::Unavailable);
    }

    fn ready(&self, booted: Booted, sizes: PartitionSizes, phase: Phase) {
        self.updates.publish(|gate| {
            gate.booted = Some(booted);
            gate.sizes = Some(sizes);
            gate.phase = phase;
        });
    }

    /// Runs the Confirm rule for the Slot on `trial`, from the Device app's
    /// link `current` and the `events` after it, and acts on its verdict:
    /// Confirm, or give up and reboot.
    async fn confirm(
        &mut self,
        trial: OnTrial,
        current: Option<CurrentLink>,
        mut events: broadcast::Receiver<LinkEvent>,
    ) {
        tracing::info!(slot = %trial.slot.slot(), os = ?trial.os, "the booted Slot is on trial");
        // The Tray port is bound before the Device daemon runs
        // (`DeviceDaemon::bind`).
        let mut rule = ConfirmRule::start(Instant::now(), true, current);
        let mut verdict = rule.on(TrialEvent::Timer, Instant::now());
        loop {
            let wake = match verdict {
                Verdict::Confirm => return self.confirmed(trial).await,
                Verdict::GiveUp(reason) => return self.give_up(trial, reason).await,
                Verdict::WaitUntil(moment) => Some(moment),
                Verdict::WaitForPort => None,
            };
            let event = tokio::select! {
                event = events.recv() => match event {
                    Ok(event) => TrialEvent::Link(event),
                    Err(RecvError::Lagged(missed)) => {
                        tracing::warn!(missed, "missed Device app link events");
                        TrialEvent::Timer
                    }
                    // The feed lives as long as the Device daemon.
                    Err(RecvError::Closed) => return,
                },
                () = sleep_until(wake) => TrialEvent::Timer,
            };
            verdict = rule.on(event, Instant::now());
        }
    }

    /// The Device app ran healthily on the Slot on `trial`: kept.
    async fn confirmed(&self, trial: OnTrial) {
        let history = until_done("cannot Confirm the booted Slot", || {
            let updates = self.updates.clone();
            async move {
                blocking(move || updates.take_step(|history| steps::confirm(history, trial)))
                    .await?
            }
        })
        .await;
        tracing::info!(slot = %trial.slot.slot(), os = ?trial.os, "the booted Slot is Confirmed");
        self.updates.publish(|gate| gate.phase = Phase::Idle);
        self.updates
            .set_status(|status| status.os_update = history.outcome.status());
    }

    /// The Device app failed on the Slot on `trial` (`reason`): the other
    /// Slot boots next, and the Device reboots.
    async fn give_up(&self, trial: OnTrial, reason: RollbackReason) {
        tracing::error!(?reason, slot = %trial.slot.slot(), os = ?trial.os, "the Device app failed on the booted Slot; giving it up");
        let history = until_done("cannot give the booted Slot up", || {
            let updates = self.updates.clone();
            async move {
                blocking(move || updates.take_step(|history| steps::give_up(history, trial)))
                    .await?
            }
        })
        .await;
        self.updates
            .publish(|gate| gate.phase = Phase::RebootPending);
        self.updates
            .set_status(|status| status.os_update = history.outcome.status());
        self.reboot().await;
    }

    /// Reads `written` back from the storage; switches to it if it is the
    /// package, and reboots. Refused as damaged (or a storage failure) and
    /// Idle again if not.
    async fn install(&mut self, written: Written) {
        let os = identity_of(&written.manifest);
        let images = OsImages::of(&written.manifest);
        let slot = written.slot;
        let updates = self.updates.clone();
        let read = blocking(move || holds(&updates.inner.slots, slot.slot(), images))
            .await
            .map_err(ReadBack::Failed)
            .and_then(|read| read);
        if let Err(failure) = read {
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
        // The history may be saved and the boot environment not, or written
        // in part: the same change again finishes it (`Change::apply`).
        let history = until_done("cannot switch Slots", || {
            let updates = self.updates.clone();
            async move {
                blocking(move || {
                    updates.take_step(|history| steps::switch(history, slot, os, images))
                })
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
}

/// Reads the boot environment, decides the boot from it and the history
/// ([`after_boot`]), reading the booted Slot back only where the table needs
/// it, and applies the change ([`OsUpdates::take_step`]). Blocks; on an
/// error nothing is decided, and the caller starts over (which finishes a
/// change applied in part).
fn decide(updates: &OsUpdates, booted: Booted) -> io::Result<Decided> {
    let mut env = updates.inner.boot_env.read()?;
    let history = updates.history();
    let mut unread = None;
    let decided = after_boot(&env, Some(booted), &history, |os| {
        let Some(images) = history.images_of(os) else {
            tracing::warn!(
                ?os,
                "the history keeps no images of the last update: the booted Slot cannot be checked"
            );
            return false;
        };
        match holds(&updates.inner.slots, booted.slot(), images) {
            Ok(()) => true,
            Err(ReadBack::Differs(what)) => {
                tracing::warn!(
                    what,
                    ?os,
                    "the booted Slot is not the last update's package: Flashed since"
                );
                false
            }
            Err(ReadBack::Failed(error)) => {
                unread = Some(error);
                false
            }
        }
    });
    if let Some(error) = unread {
        return Err(io::Error::new(
            error.kind(),
            format!("cannot read the booted Slot back: {error}"),
        ));
    }
    for (name, value) in decided.change.writes().iter() {
        if value.is_empty() {
            env.remove(name);
        } else {
            env.insert(name.to_owned(), value.to_owned());
        }
    }
    let os_sha256 = BootVars(&env).os(booted.slot()).map(|os| os.sha256);
    let change = decided.change;
    let history = updates.take_step(|_| change)?;
    Ok(Decided {
        boot: decided.boot,
        history,
        os_sha256,
    })
}

/// Whether `slot` holds the package of `images`: each image's hash read from
/// the storage, and zeros after the boot image to its partition's end.
/// Blocks.
fn holds(slots: &SlotDevices, slot: Slot, images: OsImages) -> Result<(), ReadBack> {
    let boot = slots
        .read_back(SlotPart::Boot, slot, images.boot.len)
        .map_err(ReadBack::Failed)?;
    if boot != images.boot.sha256 {
        return Err(ReadBack::Differs("boot image"));
    }
    if !slots
        .tail_is_zero(SlotPart::Boot, slot, images.boot.len)
        .map_err(ReadBack::Failed)?
    {
        return Err(ReadBack::Differs("boot partition after the image"));
    }
    let root = slots
        .read_back(SlotPart::Root, slot, images.root.len)
        .map_err(ReadBack::Failed)?;
    if root != images.root.sha256 {
        return Err(ReadBack::Differs("root image"));
    }
    Ok(())
}

/// Waits until `moment`; forever without one.
async fn sleep_until(moment: Option<Instant>) {
    match moment {
        Some(moment) => tokio::time::sleep_until(moment).await,
        None => std::future::pending().await,
    }
}
