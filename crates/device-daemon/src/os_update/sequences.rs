//! The pure core against a [`FakeBoot`], whose reboots pick the Slot as the
//! Device's U-Boot does: the steps the OS update runner takes, in its order,
//! each change applied as the runner must ([`Change::apply`]: the history,
//! then the boot environment through [`BootEnv::write`]), and what the
//! Device boots after them. The crash-point sweep cuts every write of every
//! step short in every way it can end, and checks where the Device ends up.
//!
//! The Device daemon's `os_update` tests (`power_loss`) sweep power losses
//! and failures, at every write of the boot environment and every save of
//! the history, through the real runner, the transfer and the start, so
//! they cannot drift from the runner's order as this copy of it can. This
//! sweep stays for what they leave out, in milliseconds: the Device daemon
//! stopped (systemd restarting it) at every write while the Device runs on,
//! and an update after one Confirmed before.

use crate::os_update::after_boot::{Boot, after_boot};
use crate::os_update::boot_env::BootEnv;
use crate::os_update::boot_vars::{self, BootVars, EnvWrites};
use crate::os_update::history::{OsHistory, OsImages, OsOutcome};
use crate::os_update::slots::{Booted, Inactive, MountedRoot, SlotDevices, SlotPart};
use crate::os_update::steps::{self, Change, OnTrial};
use protocol::{FallbackReason, PackageIdentity, Sha256Hash, Slot, SoftwareVersion};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use test_support::FakeBoot;

/// A good TinyThing OS: its Device app runs and draws.
const GOOD_OS: PackageIdentity = PackageIdentity {
    version: SoftwareVersion::new(0, 2, 0),
    sha256: Sha256Hash([0x2a; 32]),
};

/// A broken TinyThing OS: it boots, but its Device app never draws.
const BAD_OS: PackageIdentity = PackageIdentity {
    version: SoftwareVersion::new(0, 2, 0),
    sha256: Sha256Hash([0xba; 32]),
};

/// A good TinyThing OS installed before the one under test.
const FIRST_OS: PackageIdentity = PackageIdentity {
    version: SoftwareVersion::new(0, 1, 5),
    sha256: Sha256Hash([0x1f; 32]),
};

/// The images the history keeps at a switch. Here a Slot holds a package
/// when its root starts with the package's hash ([`Device::start`]), so the
/// images are not looked at.
const IMAGES: OsImages = OsImages {
    boot: os_package::Part {
        len: 0,
        sha256: Sha256Hash([0; 32]),
    },
    root: os_package::Part {
        len: 0,
        sha256: Sha256Hash([0; 32]),
    },
};

/// How a write is cut short.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cut {
    /// The Device daemon stops before the write; the Device runs on, and
    /// the Device daemon starts again.
    Stopped,
    /// The power goes before the write.
    PowerLost,
    /// The power goes during the write: a boot environment is left damaged
    /// (one `uboot.env`, rewritten in place); a history file is the old one
    /// (replaced by a rename); a partition is half written.
    Torn,
}

/// What a persistent write writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Write {
    History,
    Env,
    Partition,
}

/// Which write is cut short, counted from when it was armed.
#[derive(Debug, Default)]
struct Faults {
    state: Mutex<FaultState>,
}

#[derive(Debug, Default)]
struct FaultState {
    /// The writes counted, in order.
    log: Vec<Write>,
    cut: Option<(usize, Cut)>,
}

impl Faults {
    fn state(&self) -> MutexGuard<'_, FaultState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts the writes from now on, cutting write `at` short with `cut`.
    fn arm(&self, at: usize, cut: Cut) {
        *self.state() = FaultState {
            log: Vec::new(),
            cut: Some((at, cut)),
        };
    }

    /// The cut, which happened: nothing more is cut short.
    fn take_cut(&self) -> Cut {
        let (_, cut) = self.state().cut.take().expect("a write cut short");
        cut
    }

    /// One write of `what`: `Err` with how it is cut short, if it is.
    fn write(&self, what: Write) -> Result<(), Cut> {
        let mut state = self.state();
        let at = state.log.len();
        state.log.push(what);
        match state.cut {
            Some((cut_at, cut)) if cut_at == at => Err(cut),
            _ => Ok(()),
        }
    }
}

/// The error of a write cut short.
fn cut_error(cut: Cut) -> io::Error {
    io::Error::other(format!("cut short: {cut:?}"))
}

/// The [`FakeBoot`]'s boot environment as the Device daemon sees it, with
/// its writes counted and cut short as the [`Faults`] say. A write goes
/// through the fake's checked write, which fails on a damaged environment.
#[derive(Debug)]
struct FaultyEnv {
    boot: FakeBoot,
    faults: Arc<Faults>,
}

impl BootEnv for FaultyEnv {
    fn read(&self) -> io::Result<BTreeMap<String, String>> {
        self.boot
            .env()
            .ok_or_else(|| io::Error::other("Cannot read environment"))
    }

    fn write(&self, writes: &EnvWrites) -> io::Result<()> {
        if let Err(cut) = self.faults.write(Write::Env) {
            if cut == Cut::Torn {
                self.boot.damage_env();
            }
            return Err(cut_error(cut));
        }
        self.boot.write_vars(&writes.iter().collect::<Vec<_>>())
    }
}

/// A step's result: `Err` when a write was cut short.
type Step<T> = Result<T, Cut>;

/// A Device with its boot, and the Device daemon: its history in memory and
/// on disk.
struct Device {
    boot: FakeBoot,
    env: FaultyEnv,
    slots: SlotDevices,
    /// What the Device daemon holds.
    history: OsHistory,
    /// The `state` file.
    saved: Arc<Mutex<OsHistory>>,
    faults: Arc<Faults>,
    /// How a write was cut short, if one was.
    cut: Option<Cut>,
}

impl Device {
    /// Just Flashed, and the Device daemon started once.
    fn flashed() -> Self {
        let boot = FakeBoot::flashed();
        // `FakeBoot::slot_devices` gives the library's own type, not the one
        // of this test build: the same paths make this one.
        let slots = SlotDevices::new(
            boot.partitions_path(),
            boot.cmdline_path(),
            MountedRoot::RecordedIn(boot.root_record_path()),
        );
        let faults = Arc::new(Faults::default());
        let mut device = Self {
            env: FaultyEnv {
                boot: boot.clone(),
                faults: faults.clone(),
            },
            boot,
            slots,
            history: OsHistory::default(),
            saved: Arc::default(),
            faults,
            cut: None,
        };
        assert_eq!(device.start().unwrap(), Boot::Kept(device.booted()));
        device
    }

    fn booted(&self) -> Booted {
        self.slots.booted().expect("a known booted Slot")
    }

    fn env(&self) -> BTreeMap<String, String> {
        self.env.read().expect("a readable boot environment")
    }

    /// `change`, applied as the runner applies it.
    fn apply(&mut self, change: Change) -> Step<()> {
        let saved = self.saved.clone();
        let faults = self.faults.clone();
        let applied = change.apply(
            |history| {
                faults.write(Write::History).map_err(cut_error)?;
                *saved.lock().unwrap_or_else(PoisonError::into_inner) = history.clone();
                Ok(())
            },
            &self.env,
        );
        match applied {
            Ok(history) => {
                self.history = history;
                Ok(())
            }
            Err(error) => {
                assert!(
                    error.to_string().starts_with("cut short"),
                    "a write failed: {error}"
                );
                Err(self.crash())
            }
        }
    }

    /// The Device daemon stopped (or the power went) at a write: it starts
    /// again from the `state` file.
    fn crash(&mut self) -> Cut {
        let cut = self.faults.take_cut();
        self.history = self
            .saved
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        self.cut = Some(cut);
        cut
    }

    /// The Device daemon starts: [`after_boot`], applied. A Slot holds a
    /// package when its root starts with the package's hash ([`stream`]).
    fn start(&mut self) -> Step<Boot> {
        let booted = self.booted();
        let decided = after_boot(&self.env(), booted, &self.history, |os| {
            self.os_in(booted.slot()) == os.sha256.0
        });
        self.apply(decided.change)?;
        Ok(decided.boot)
    }

    /// Reboots, and the Device daemon starts.
    fn reboot(&mut self) -> Step<Boot> {
        self.boot.reboot();
        self.start()
    }

    /// An OS update of `os` into the Slot not booted, up to the reboot.
    fn install(&mut self, os: PackageIdentity) -> Step<Inactive> {
        let target = self.booted().inactive();
        assert_ne!(target.slot(), self.boot.booted(), "writing the booted Slot");
        self.apply(steps::before_writing(&self.history, target))?;
        self.stream(target, os)?;
        self.apply(steps::switch(&self.history, target, os, IMAGES))?;
        Ok(target)
    }

    /// The payload into `slot`'s root: here only the package's hash, which
    /// says which TinyThing OS the Slot runs.
    fn stream(&mut self, slot: Inactive, os: PackageIdentity) -> Step<()> {
        let bytes = match self.faults.write(Write::Partition) {
            Ok(()) => &os.sha256.0[..],
            Err(Cut::Torn) => &os.sha256.0[..16],
            Err(_) => return Err(self.crash()),
        };
        let mut writer = self.slots.writer(SlotPart::Root, slot).unwrap();
        writer.write(bytes).unwrap();
        writer.finish().unwrap();
        if bytes.len() < 32 {
            return Err(self.crash());
        }
        Ok(())
    }

    /// The hash of the TinyThing OS in `slot`; all zeros for a Flashed one,
    /// something else for a half-written one.
    fn os_in(&self, slot: Slot) -> [u8; 32] {
        let root = fs::read(self.slots.partition(SlotPart::Root, slot)).unwrap();
        root[..32].try_into().unwrap()
    }

    /// Whether the Device app of the TinyThing OS in `slot` runs and draws.
    fn healthy(&self, slot: Slot) -> bool {
        [[0; 32], GOOD_OS.sha256.0, FIRST_OS.sha256.0].contains(&self.os_in(slot))
    }

    /// The Confirm of the Slot on `trial`.
    fn confirm(&mut self, trial: OnTrial) -> Step<()> {
        self.apply(steps::confirm(&self.history, trial))
    }

    /// The give-up of the Slot on `trial`.
    fn give_up(&mut self, trial: OnTrial) -> Step<()> {
        self.apply(steps::give_up(&self.history, trial))
    }

    /// The Device daemon's part of an OS update of `os`, from a reboot to
    /// the first start that keeps a Slot after it, as the runner drives it:
    /// the Confirm rule passes a Slot whose OS is healthy and gives up one
    /// whose OS is not. After a cut it goes on from where the Device is (an
    /// install cut short is not taken up again: the Tray app would send the
    /// package again). The Slot kept at the end.
    fn update(&mut self, os: PackageIdentity) -> Booted {
        #[derive(Debug, Clone, Copy)]
        enum Next {
            Reboot,
            Start,
            Install,
        }
        let mut next = Next::Reboot;
        let mut attempted = false;
        for _ in 0..40 {
            let step = match next {
                Next::Reboot => {
                    self.boot.reboot();
                    Ok(Next::Start)
                }
                Next::Install => {
                    attempted = true;
                    self.install(os).map(|_| Next::Reboot)
                }
                Next::Start => match self.start() {
                    Err(cut) => Err(cut),
                    Ok(Boot::Kept(slot)) if attempted => return slot,
                    Ok(Boot::Kept(_)) => Ok(Next::Install),
                    Ok(Boot::RebootPending(_)) => Ok(Next::Reboot),
                    Ok(Boot::Trial(trial)) => if self.healthy(trial.slot.slot()) {
                        self.confirm(trial)
                    } else {
                        self.give_up(trial)
                    }
                    .map(|()| Next::Reboot),
                },
            };
            next = match step {
                Ok(next) => next,
                Err(Cut::Stopped) => Next::Start,
                Err(Cut::PowerLost | Cut::Torn) => Next::Reboot,
            };
        }
        panic!("no Slot kept after 40 steps");
    }
}

/// Before the update under test: just Flashed (it goes into Slot B), or
/// with [`FIRST_OS`] Confirmed in Slot B (it goes into Slot A).
#[derive(Debug, Clone, Copy)]
enum Before {
    Flashed,
    FirstUpdate,
}

impl Before {
    fn device(self) -> Device {
        let mut device = Device::flashed();
        if let Self::FirstUpdate = self {
            assert_eq!(device.update(FIRST_OS).slot(), Slot::B);
            assert_eq!(
                device.history.outcome,
                OsOutcome::Confirmed {
                    os: FIRST_OS,
                    slot: Slot::B
                }
            );
        }
        device
    }
}

/// Checks that a Device that kept `kept` after an update of `os`, which
/// started from the history `before`, is in a safe place, and stays there.
fn check_end(device: &mut Device, kept: Booted, os: PackageIdentity, before: &OsHistory) {
    let context = format!(
        "{:?}, kept {kept:?}, {:?}, env {:?}",
        device.cut,
        device.history,
        device.boot.env()
    );
    let slot = kept.slot();
    let history = device.history.clone();
    assert!(device.healthy(slot), "an unhealthy OS kept: {context}");
    if device.os_in(slot) == os.sha256.0 {
        assert_eq!(
            history.outcome,
            OsOutcome::Confirmed { os, slot },
            "{context}"
        );
        assert!(!history.failed_before(os.sha256), "{context}");
    } else {
        // Still the TinyThing OS from before the update.
        match history.outcome {
            OsOutcome::FellBack {
                os: fell,
                slot: from,
                reason,
            } => {
                assert_eq!(fell, os, "{context}");
                assert_ne!(from, slot, "{context}");
                let failed = reason != FallbackReason::Interrupted;
                assert_eq!(history.failed_before(os.sha256), failed, "{context}");
                if device.healthy(from) {
                    assert!(!failed, "a good OS counted as failed: {context}");
                }
            }
            // Cut short before the switch: as it was; or Confirmed in the
            // other Slot, then a reset boot environment booted this one.
            outcome => assert!(
                outcome == before.outcome || outcome == OsOutcome::Idle,
                "{context}"
            ),
        }
    }
    let env = device.env();
    let vars = BootVars(&env);
    assert_eq!(vars.active(), slot, "{context}");
    assert_eq!(vars.trial(), None, "{context}");
    assert_eq!(
        env.get(&format!("slot_{}_tries", boot_vars::letter(slot)))
            .map(String::as_str),
        Some("3"),
        "{context}"
    );
    for _ in 0..5 {
        assert_eq!(device.reboot().unwrap(), Boot::Kept(kept), "{context}");
        assert_eq!(device.history, history, "{context}");
    }
}

/// The writes of an update of `os` from `before` with nothing cut short.
fn writes_of(before: Before, os: PackageIdentity) -> Vec<Write> {
    let mut device = before.device();
    device.faults.arm(usize::MAX, Cut::Stopped);
    device.update(os);
    device.faults.state().log.clone()
}

#[test]
fn an_update_with_nothing_cut_short_ends_confirmed_or_given_up() {
    for before in [Before::Flashed, Before::FirstUpdate] {
        let mut device = before.device();
        let history = device.history.clone();
        let kept = device.update(GOOD_OS);
        assert_eq!(device.os_in(kept.slot()), GOOD_OS.sha256.0, "{before:?}");
        check_end(&mut device, kept, GOOD_OS, &history);

        let mut device = before.device();
        let history = device.history.clone();
        let kept = device.update(BAD_OS);
        assert_eq!(
            device.history.outcome,
            OsOutcome::FellBack {
                os: BAD_OS,
                slot: kept.inactive().slot(),
                reason: FallbackReason::AppUnhealthy
            },
            "{before:?}"
        );
        check_end(&mut device, kept, BAD_OS, &history);
    }
}

#[test]
fn every_write_of_every_step_cut_short_in_every_way_ends_safe() {
    let mut points = 0;
    for before in [Before::Flashed, Before::FirstUpdate] {
        for os in [GOOD_OS, BAD_OS] {
            let writes = writes_of(before, os);
            // The keep at the first start, the install (before writing, the
            // payload, the switch), the trial, the Confirm or give-up, and
            // the start after it.
            assert!(writes.len() >= 8, "{before:?} {writes:?}");
            for (at, write) in writes.iter().enumerate() {
                for cut in [Cut::Stopped, Cut::PowerLost, Cut::Torn] {
                    let mut device = before.device();
                    let history = device.history.clone();
                    device.faults.arm(at, cut);

                    let kept = device.update(os);

                    let context = format!("{before:?} {os:?} write {at} ({write:?}) {cut:?}");
                    assert_eq!(device.cut, Some(cut), "{context}");
                    check_end(&mut device, kept, os, &history);
                    points += 1;
                }
            }
        }
    }
    assert!(points >= 4 * 8 * 3, "{points}");
}

#[test]
fn after_a_switch_the_reboot_boots_the_new_slot_on_trial() {
    let mut device = Device::flashed();
    let new = device.install(GOOD_OS).unwrap();

    assert_eq!(new.slot(), Slot::B);
    let boot = device.reboot().unwrap();
    assert_eq!(device.booted().slot(), Slot::B);
    assert_eq!(
        boot,
        Boot::Trial(OnTrial {
            slot: device.booted(),
            os: Some(GOOD_OS)
        })
    );
    assert_eq!(
        device.history.outcome,
        OsOutcome::Trial {
            os: GOOD_OS,
            slot: Slot::B
        }
    );
}

#[test]
fn a_slot_never_confirmed_in_three_boots_falls_back_to_the_old_one_for_good() {
    let mut device = Device::flashed();
    device.install(BAD_OS).unwrap();

    for _ in 0..3 {
        assert!(matches!(device.reboot().unwrap(), Boot::Trial(_)));
        assert_eq!(device.booted().slot(), Slot::B);
    }
    assert_eq!(device.reboot().unwrap(), Boot::Kept(device.booted()));
    assert_eq!(device.booted().slot(), Slot::A);

    let fell_back = OsOutcome::FellBack {
        os: BAD_OS,
        slot: Slot::B,
        reason: FallbackReason::NeverConfirmed,
    };
    assert_eq!(device.history.outcome, fell_back);
    assert!(device.history.failed_before(BAD_OS.sha256));
    assert!(!device.env().contains_key("tt_trial"));
    for _ in 0..10 {
        assert_eq!(device.reboot().unwrap(), Boot::Kept(device.booted()));
        assert_eq!(device.booted().slot(), Slot::A);
    }
    assert_eq!(device.history.outcome, fell_back);
}

#[test]
fn a_slot_that_does_not_even_start_the_device_daemon_falls_back_after_three_boots() {
    let mut device = Device::flashed();
    device.install(BAD_OS).unwrap();

    // The new Slot hangs before the Device daemon starts.
    for _ in 0..3 {
        assert_eq!(device.boot.reboot(), Slot::B);
    }
    assert_eq!(device.reboot().unwrap(), Boot::Kept(device.booted()));
    assert_eq!(device.booted().slot(), Slot::A);
    assert_eq!(
        device.history.outcome,
        OsOutcome::FellBack {
            os: BAD_OS,
            slot: Slot::B,
            reason: FallbackReason::NeverConfirmed
        }
    );
}

#[test]
fn a_confirm_on_the_last_try_still_keeps_the_slot() {
    let mut device = Device::flashed();
    device.install(GOOD_OS).unwrap();
    device.reboot().unwrap();
    device.reboot().unwrap();
    let Boot::Trial(trial) = device.reboot().unwrap() else {
        panic!("not on trial");
    };
    assert_eq!(device.env()["slot_b_tries"], "0");

    device.confirm(trial).unwrap();

    assert_eq!(device.reboot().unwrap(), Boot::Kept(trial.slot));
}

#[test]
fn a_kept_slot_survives_many_quick_reboots_because_its_tries_are_reset_at_start() {
    // Without the reset U-Boot switches Slots after three boots (the
    // `uboot` port's own tests).
    let mut device = Device::flashed();
    for _ in 0..20 {
        assert_eq!(device.reboot().unwrap(), Boot::Kept(device.booted()));
        assert_eq!(device.booted().slot(), Slot::A);
    }
}

#[test]
fn a_second_update_goes_into_the_slot_not_booted() {
    let mut device = Before::FirstUpdate.device();

    assert_eq!(device.install(GOOD_OS).unwrap().slot(), Slot::A);
    let boot = device.reboot().unwrap();
    assert_eq!(device.booted().slot(), Slot::A);
    assert_eq!(
        boot,
        Boot::Trial(OnTrial {
            slot: device.booted(),
            os: Some(GOOD_OS)
        })
    );
    // Slot B still names the package that wrote it.
    assert_eq!(BootVars(&device.env()).os(Slot::B), Some(FIRST_OS));
}

/// Installs `os` up to the switch, whose boot environment write the power
/// cuts short: the boot environment is left damaged.
fn switch_torn(device: &mut Device, os: PackageIdentity) {
    let target = device.booted().inactive();
    device
        .apply(steps::before_writing(&device.history, target))
        .unwrap();
    device.stream(target, os).unwrap();
    // The history, then the boot environment's write.
    device.faults.arm(1, Cut::Torn);
    assert_eq!(
        device.apply(steps::switch(&device.history, target, os, IMAGES)),
        Err(Cut::Torn)
    );
}

#[test]
fn power_lost_during_the_switch_into_b_keeps_the_old_os_as_a_reset_not_a_failure() {
    let mut device = Device::flashed();
    switch_torn(&mut device, GOOD_OS);

    // U-Boot's default environment boots Slot A, the old one.
    assert_eq!(device.reboot().unwrap(), Boot::Kept(device.booted()));
    assert_eq!(device.booted().slot(), Slot::A);
    assert_eq!(
        device.history.outcome,
        OsOutcome::FellBack {
            os: GOOD_OS,
            slot: Slot::B,
            reason: FallbackReason::Interrupted
        }
    );
    assert!(!device.history.failed_before(GOOD_OS.sha256));
}

#[test]
fn power_lost_during_the_switch_into_a_puts_the_trial_back() {
    let mut device = Before::FirstUpdate.device();
    switch_torn(&mut device, BAD_OS);

    // U-Boot's default environment boots Slot A, the new one: on trial, not
    // kept.
    let boot = device.reboot().unwrap();
    assert_eq!(device.booted().slot(), Slot::A);
    let Boot::Trial(trial) = boot else {
        panic!("not on trial: {boot:?}");
    };
    assert_eq!(trial.os, Some(BAD_OS));
    assert_eq!(BootVars(&device.env()).trial(), Some(Slot::A));

    device.give_up(trial).unwrap();

    assert_eq!(device.reboot().unwrap(), Boot::Kept(device.booted()));
    assert_eq!(device.booted().slot(), Slot::B);
    assert_eq!(device.os_in(Slot::B), FIRST_OS.sha256.0);
    assert!(device.history.failed_before(BAD_OS.sha256));
}

#[test]
fn a_reset_during_a_trial_in_a_puts_the_trial_back() {
    let mut device = Before::FirstUpdate.device();
    device.install(GOOD_OS).unwrap();
    assert!(matches!(device.reboot().unwrap(), Boot::Trial(_)));
    assert_eq!(device.booted().slot(), Slot::A);

    device.boot.damage_env();

    let boot = device.reboot().unwrap();
    assert_eq!(device.booted().slot(), Slot::A);
    assert_eq!(
        boot,
        Boot::Trial(OnTrial {
            slot: device.booted(),
            os: Some(GOOD_OS)
        })
    );
    assert_eq!(BootVars(&device.env()).trial(), Some(Slot::A));
}

#[test]
fn a_reset_during_a_trial_in_b_falls_back_as_a_reset_not_a_failure() {
    let mut device = Device::flashed();
    device.install(GOOD_OS).unwrap();
    device.reboot().unwrap();

    device.boot.damage_env();

    assert_eq!(device.reboot().unwrap(), Boot::Kept(device.booted()));
    assert_eq!(device.booted().slot(), Slot::A);
    assert_eq!(
        device.history.outcome,
        OsOutcome::FellBack {
            os: GOOD_OS,
            slot: Slot::B,
            reason: FallbackReason::Interrupted
        }
    );
    assert!(!device.history.failed_before(GOOD_OS.sha256));
}

#[test]
fn a_give_up_cut_short_after_its_history_finishes_the_give_up() {
    for cut in [Cut::Stopped, Cut::PowerLost, Cut::Torn] {
        for before in [Before::Flashed, Before::FirstUpdate] {
            let mut device = before.device();
            let old = device.booted();
            device.install(BAD_OS).unwrap();
            let Boot::Trial(trial) = device.reboot().unwrap() else {
                panic!("not on trial");
            };
            // The history saved, the boot environment's write cut short.
            device.faults.arm(1, cut);
            assert_eq!(device.give_up(trial), Err(cut));
            if cut != Cut::Stopped {
                device.boot.reboot();
            }

            let boot = device.start().unwrap();

            let context = format!("{cut:?} {before:?}");
            match (cut, trial.slot.slot()) {
                // U-Boot's defaults booted the given-up Slot A: on trial
                // again, given up again by the Confirm rule.
                (Cut::Torn, Slot::A) => {
                    assert!(matches!(boot, Boot::Trial(_)), "{context}");
                    continue;
                }
                // U-Boot's defaults booted the old Slot A.
                (Cut::Torn, Slot::B) => assert_eq!(boot, Boot::Kept(old), "{context}"),
                _ => {
                    assert_eq!(boot, Boot::RebootPending(old.slot()), "{context}");
                    assert_eq!(device.reboot().unwrap(), Boot::Kept(old), "{context}");
                }
            }
            assert_eq!(
                device.history.outcome,
                OsOutcome::FellBack {
                    os: BAD_OS,
                    slot: trial.slot.slot(),
                    reason: FallbackReason::AppUnhealthy
                },
                "{context}"
            );
        }
    }
}

#[test]
fn a_device_daemon_restarted_between_the_switch_and_its_reboot_reboots_into_the_new_slot() {
    let mut device = Device::flashed();
    device.install(GOOD_OS).unwrap();

    assert_eq!(device.start().unwrap(), Boot::RebootPending(Slot::B));
    assert_eq!(
        device.history.outcome,
        OsOutcome::Switching {
            os: GOOD_OS,
            slot: Slot::B
        }
    );
    assert!(matches!(device.reboot().unwrap(), Boot::Trial(_)));
    assert_eq!(device.booted().slot(), Slot::B);
}

#[test]
fn a_write_into_a_damaged_boot_environment_fails() {
    let device = Device::flashed();
    device.boot.damage_env();

    assert!(
        device
            .env
            .write(&EnvWrites::from([("slot_active", "b")]))
            .is_err()
    );
    assert!(device.env.read().is_err());
}
