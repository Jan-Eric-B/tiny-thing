//! The one task that decides at every start what the boot is, runs the
//! Confirm of a Slot on trial, and takes every package written whole the rest
//! of its way: read back, switch, reboot. It publishes how far it is
//! ([`Phase`]) and the OS fields of the Device status.
//!
//! The order at start is the module's (see [`os_update`](super)): the Device
//! app's links followed first (by the Device daemon, [`Start`]), then the
//! boot decided ([`after_boot`]) and its change applied, then acted on; a
//! Slot on trial waits for any restart of the Device app (App updates
//! getting ready) before its Confirm starts.

use super::after_boot::{AfterBoot, Boot, after_boot};
use super::boot_vars::BootVars;
use super::confirm::{ConfirmRule, Verdict};
use super::history::{OsHistory, OsImages};
use super::os_release;
use super::rebooter::Rebooter;
use super::slots::{Booted, Inactive, SlotDevices, SlotPart};
use super::steps::{self, OnTrial};
use super::updates::{Job, OsUpdates, Phase, Written, identity_of};
use crate::app_update::health::{CurrentLink, LinkId};
use crate::app_update::{AppUpdates, LinkEvent, TrialEvent, blocking, until_done};
use os_package::PartitionSizes;
use protocol::{OsIdentity, PackageIdentity, RefusedReason, RollbackReason, Sha256Hash, Slot};
use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, mpsc};
use tokio::time::Instant;

/// The runner of OS updates ([module docs](self)).
#[derive(Debug)]
pub(crate) struct Runner {
    updates: OsUpdates,
    rebooter: Arc<dyn Rebooter>,
    jobs: mpsc::UnboundedReceiver<Job>,
}

/// What the Device daemon hands the runner when it starts.
#[derive(Debug)]
pub(crate) struct Start {
    /// The Device app's link open when the Device daemon started, and every
    /// event after it ([`AppHealth::follow`](crate::app_update::AppHealth::follow)),
    /// taken before anything at start could restart the Device app.
    pub(crate) current: Option<CurrentLink>,
    pub(crate) events: broadcast::Receiver<LinkEvent>,
    /// App updates, whose getting ready may restart the Device app, which
    /// ends the links open before.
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
        jobs: mpsc::UnboundedReceiver<Job>,
    ) -> Self {
        Self {
            updates,
            rebooter,
            jobs,
        }
    }

    /// Gets ready (and runs the Confirm of a Slot on trial), then installs
    /// what arrives, for as long as the Device daemon runs.
    pub(crate) async fn run(mut self, start: Start) {
        let Start {
            current,
            events,
            app_updates,
        } = start;
        let Some(boot) = self.open().await else {
            return;
        };
        match boot {
            Boot::Trial(trial) => {
                // A restart of the Device app at start ends the links open
                // before it: they belong to the Device app stopped.
                let restarted = app_updates.restarted_at_start().await;
                self.confirm(trial, current, events, restarted).await;
            }
            Boot::RebootPending(_) => self.reboot().await,
            Boot::Kept(_) => drop(events),
        }
        while let Some(job) = self.jobs.recv().await {
            match job {
                Job::Install(written) => self.install(written).await,
                Job::BeforeWriting { slot, os } => self.before_writing_again(slot, os).await,
            }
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
            let release = os_release::read(&updates.inner.os_release);
            Ok::<_, io::Error>((booted, sizes, release))
        })
        .await
        .and_then(|found| found);
        let (booted, sizes, release) = match found {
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
        let os = release.map(|release| OsIdentity {
            version: release.version,
            sha256: decided.os_sha256,
            image: release.image,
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
    /// link `current` and the `events` after it (leaving out the links
    /// before `restarted`, if the Device app was restarted at start), and
    /// acts on its verdict: Confirm, or give up and reboot.
    async fn confirm(
        &mut self,
        trial: OnTrial,
        current: Option<CurrentLink>,
        events: broadcast::Receiver<LinkEvent>,
        restarted: Option<LinkId>,
    ) {
        tracing::info!(slot = %trial.slot.slot(), os = ?trial.os, ?restarted, "the booted Slot is on trial");
        let rule = ConfirmRule::start(Instant::now(), current, restarted);
        match judge(rule, events).await {
            Judged::Confirm => self.confirmed(trial).await,
            Judged::GiveUp(reason) => self.give_up(trial, reason).await,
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

    /// The first step of a transfer of `os` into `slot` failed
    /// ([`OsUpdates::before_writing_failed`]): applies it again until it is
    /// done, then reports the transfer refused, and a package may begin.
    async fn before_writing_again(&self, slot: Inactive, os: PackageIdentity) {
        until_done("cannot have the booted Slot boot whatever happens", || {
            let updates = self.updates.clone();
            async move {
                blocking(move || updates.take_step(|history| steps::before_writing(history, slot)))
                    .await?
            }
        })
        .await;
        self.updates.publish(|gate| gate.phase = Phase::Idle);
        self.updates.refuse(RefusedReason::Storage, Some(os));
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

/// What the Confirm rule decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Judged {
    Confirm,
    GiveUp(RollbackReason),
}

/// Runs `rule` on the Device app's link `events` and the clock until it
/// decides.
///
/// Missed events (the follower lagged behind a Device app that linked over
/// and over) count as a crash. A feed that has ended (the Device daemon
/// stops) leaves the clock: a Device app healthy by then is Confirmed, any
/// other given up at the rule's deadline.
async fn judge(mut rule: ConfirmRule, events: broadcast::Receiver<LinkEvent>) -> Judged {
    let mut events = Some(events);
    let mut verdict = rule.on(TrialEvent::Timer, Instant::now());
    loop {
        let wake = match verdict {
            Verdict::WaitUntil(wake) => wake,
            Verdict::Confirm => return Judged::Confirm,
            Verdict::GiveUp(reason) => return Judged::GiveUp(reason),
        };
        let event = match events.as_mut() {
            Some(feed) => tokio::select! {
                received = feed.recv() => match received {
                    Ok(event) => TrialEvent::Link(event),
                    Err(RecvError::Lagged(missed)) => {
                        tracing::error!(missed, "missed Device app link events: counted as a crash");
                        return Judged::GiveUp(RollbackReason::Crashed);
                    }
                    Err(RecvError::Closed) => {
                        tracing::error!("the Device app's link events ended: the Confirm goes on by the clock alone");
                        events = None;
                        TrialEvent::Timer
                    }
                },
                () = tokio::time::sleep_until(wake) => TrialEvent::Timer,
            },
            None => {
                tokio::time::sleep_until(wake).await;
                TrialEvent::Timer
            }
        };
        verdict = rule.on(event, Instant::now());
    }
}

/// Reads the boot environment, decides the boot from it and the history
/// ([`after_boot`]), reading the booted Slot back only where the table needs
/// it, and applies the change, all in one step ([`OsUpdates::try_step`]).
/// Blocks; on an error nothing is decided, and the caller starts over (which
/// finishes a change applied in part).
fn decide(updates: &OsUpdates, booted: Booted) -> io::Result<Decided> {
    let (history, (boot, os_sha256)) = updates.try_step(|history| {
        let mut env = updates.inner.boot_env.read()?;
        let decided = decide_from(updates, booted, &env, history)?;
        decided.change.writes().apply_to(&mut env);
        let os_sha256 = BootVars(&env).os(booted.slot()).map(|os| os.sha256);
        Ok((decided.change, (decided.boot, os_sha256)))
    })?;
    Ok(Decided {
        boot,
        history,
        os_sha256,
    })
}

/// [`after_boot`] on `env` and `history`, reading the booted Slot back if
/// the table asks; an error if that read fails.
fn decide_from(
    updates: &OsUpdates,
    booted: Booted,
    env: &BTreeMap<String, String>,
    history: &OsHistory,
) -> io::Result<AfterBoot> {
    let mut unread = None;
    let decided = after_boot(env, booted, history, |os| {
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
    match unread {
        Some(error) => Err(io::Error::new(
            error.kind(),
            format!("cannot read the booted Slot back: {error}"),
        )),
        None => Ok(decided),
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::SoftwareVersion;
    use std::time::Duration;

    /// A Device app that linked, reported and drew before the rule started.
    const HEALTHY: CurrentLink = CurrentLink {
        id: LinkId(3),
        version: Some(SoftwareVersion::new(0, 9, 0)),
        drawn: true,
    };

    #[tokio::test(start_paused = true)]
    async fn missed_link_events_give_the_slot_up_as_a_crash() {
        let (feed, events) = broadcast::channel(2);
        // More than the feed holds while nobody reads: a Device app that
        // links over and over.
        for id in 4..10 {
            feed.send(LinkEvent::Opened(LinkId(id))).unwrap();
        }
        let rule = ConfirmRule::start(Instant::now(), Some(HEALTHY), None);

        assert_eq!(
            judge(rule, events).await,
            Judged::GiveUp(RollbackReason::Crashed)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn after_the_feed_ends_the_clock_alone_confirms_a_healthy_device_app() {
        let (feed, events) = broadcast::channel::<LinkEvent>(2);
        drop(feed);
        let t0 = Instant::now();
        let rule = ConfirmRule::start(t0, Some(HEALTHY), None);

        assert_eq!(judge(rule, events).await, Judged::Confirm);
        assert_eq!(Instant::now() - t0, Duration::from_secs(30));
    }

    #[tokio::test(start_paused = true)]
    async fn after_the_feed_ends_a_device_app_not_healthy_yet_is_given_up_at_the_deadline() {
        let (feed, events) = broadcast::channel::<LinkEvent>(2);
        drop(feed);
        let t0 = Instant::now();
        let rule = ConfirmRule::start(t0, None, None);

        assert_eq!(
            judge(rule, events).await,
            Judged::GiveUp(RollbackReason::NeverHealthy)
        );
        assert_eq!(Instant::now() - t0, Duration::from_secs(60));
    }
}
