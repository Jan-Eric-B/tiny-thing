//! The pure core against a [`FakeBoot`], whose reboots pick the Slot as the
//! Device's U-Boot does: the steps the OS update runner takes, in its order,
//! and what the Device boots after them.

use crate::os_update::after_boot::{Boot, after_boot};
use crate::os_update::boot_vars::{self, EnvWrites, other};
use crate::os_update::history::OsHistory;
use crate::os_update::slots::{MountedRoot, SlotDevices};
use protocol::{FallbackReason, OsUpdateState, PackageIdentity, Sha256Hash, Slot, SoftwareVersion};
use std::collections::BTreeMap;
use test_support::FakeBoot;

const NEW_OS: PackageIdentity = PackageIdentity {
    version: SoftwareVersion::new(0, 2, 0),
    sha256: Sha256Hash([0x2a; 32]),
};

/// A Device with its boot, and the Device daemon's history.
struct Device {
    boot: FakeBoot,
    slots: SlotDevices,
    history: OsHistory,
}

impl Device {
    /// Just Flashed, and the Device daemon started once.
    fn flashed() -> Self {
        let boot = FakeBoot::flashed();
        let slots = SlotDevices::new(
            boot.partitions_path(),
            boot.cmdline_path(),
            MountedRoot::RecordedIn(boot.root_record_path()),
        );
        let mut device = Self {
            boot,
            slots,
            history: OsHistory::default(),
        };
        assert_eq!(device.start(), Boot::Kept(Slot::A));
        device
    }

    fn env(&self) -> BTreeMap<String, String> {
        self.boot.env().expect("a readable boot environment")
    }

    fn write(&self, writes: &EnvWrites) {
        self.boot.set(&writes.iter().collect::<Vec<_>>());
    }

    /// The Device daemon starts: [`after_boot`], its writes, its history.
    fn start(&mut self) -> Boot {
        let decided = after_boot(&self.env(), self.slots.booted(), &self.history);
        self.write(&decided.writes);
        self.history = decided.history;
        decided.boot
    }

    /// Reboots, and the Device daemon starts.
    fn reboot(&mut self) -> Boot {
        self.boot.reboot();
        self.start()
    }

    /// An OS update of `os` into the Slot not booted, up to the reboot.
    fn install(&mut self, os: PackageIdentity) -> Slot {
        let booted = self.slots.booted().expect("a known booted Slot");
        let target = other(booted);
        self.write(&boot_vars::before_writing(target));
        // (The payload goes into the partitions here.)
        self.write(&boot_vars::switch_to(target, os));
        self.history = self.history.installed(os);
        target
    }

    /// The Confirm of `slot`, on trial with `os`.
    fn confirm(&mut self, slot: Slot, os: PackageIdentity) {
        self.write(&boot_vars::confirm(slot));
        self.history = self.history.confirmed(os);
    }

    /// The give-up of `slot`, on trial with `os`: the history first.
    fn give_up(&mut self, slot: Slot, os: PackageIdentity) {
        self.history = self.history.fell_back(os, FallbackReason::AppUnhealthy);
        self.write(&boot_vars::give_up(slot));
    }
}

fn fell_back(reason: FallbackReason) -> OsUpdateState {
    OsUpdateState::FellBack { os: NEW_OS, reason }
}

#[test]
fn after_a_switch_the_reboot_boots_the_new_slot_on_trial() {
    let mut device = Device::flashed();
    let new = device.install(NEW_OS);

    assert_eq!(new, Slot::B);
    assert_eq!(
        device.reboot(),
        Boot::Trial {
            slot: Slot::B,
            os: Some(NEW_OS)
        }
    );
    assert_eq!(device.history.outcome, OsUpdateState::Trial { os: NEW_OS });
}

#[test]
fn a_slot_never_confirmed_in_three_boots_falls_back_to_the_old_one_for_good() {
    let mut device = Device::flashed();
    device.install(NEW_OS);

    for _ in 0..3 {
        assert_eq!(
            device.reboot(),
            Boot::Trial {
                slot: Slot::B,
                os: Some(NEW_OS)
            }
        );
    }
    assert_eq!(device.reboot(), Boot::Kept(Slot::A));

    assert_eq!(
        device.history.outcome,
        fell_back(FallbackReason::NeverConfirmed)
    );
    assert!(device.history.failed_before(NEW_OS.sha256));
    assert!(!device.env().contains_key("tt_trial"));
    for _ in 0..10 {
        assert_eq!(device.reboot(), Boot::Kept(Slot::A));
    }
    assert_eq!(
        device.history.outcome,
        fell_back(FallbackReason::NeverConfirmed)
    );
}

#[test]
fn a_slot_that_does_not_even_start_the_device_daemon_falls_back_after_three_boots() {
    let mut device = Device::flashed();
    device.install(NEW_OS);

    // The new Slot hangs before the Device daemon starts.
    for _ in 0..3 {
        assert_eq!(device.boot.reboot(), Slot::B);
    }
    assert_eq!(device.reboot(), Boot::Kept(Slot::A));
    assert_eq!(
        device.history.outcome,
        fell_back(FallbackReason::NeverConfirmed)
    );
}

#[test]
fn a_confirmed_slot_is_kept_through_many_reboots() {
    let mut device = Device::flashed();
    device.install(NEW_OS);
    device.reboot();

    device.confirm(Slot::B, NEW_OS);

    for _ in 0..10 {
        assert_eq!(device.reboot(), Boot::Kept(Slot::B));
    }
    assert_eq!(
        device.history.outcome,
        OsUpdateState::Confirmed { os: NEW_OS }
    );
}

#[test]
fn a_confirm_on_the_last_try_still_keeps_the_slot() {
    let mut device = Device::flashed();
    device.install(NEW_OS);
    device.reboot();
    device.reboot();
    device.reboot();
    assert_eq!(device.env()["slot_b_tries"], "0");

    device.confirm(Slot::B, NEW_OS);

    assert_eq!(device.reboot(), Boot::Kept(Slot::B));
}

#[test]
fn a_given_up_slot_goes_back_to_the_old_one_at_the_next_boot_as_app_unhealthy() {
    let mut device = Device::flashed();
    device.install(NEW_OS);
    device.reboot();

    device.give_up(Slot::B, NEW_OS);

    assert_eq!(device.reboot(), Boot::Kept(Slot::A));
    assert_eq!(
        device.history.outcome,
        fell_back(FallbackReason::AppUnhealthy)
    );
    assert!(device.history.failed_before(NEW_OS.sha256));
    for _ in 0..10 {
        assert_eq!(device.reboot(), Boot::Kept(Slot::A));
    }
}

#[test]
fn a_device_daemon_restarted_between_the_give_up_and_its_reboot_reboots() {
    let mut device = Device::flashed();
    device.install(NEW_OS);
    device.reboot();
    device.give_up(Slot::B, NEW_OS);

    assert_eq!(device.start(), Boot::RebootPending(Slot::A));
    assert_eq!(device.reboot(), Boot::Kept(Slot::A));
    assert_eq!(
        device.history.outcome,
        fell_back(FallbackReason::AppUnhealthy)
    );
}

#[test]
fn a_device_daemon_restarted_between_the_switch_and_its_reboot_reboots_into_the_new_slot() {
    let mut device = Device::flashed();
    device.install(NEW_OS);

    assert_eq!(device.start(), Boot::RebootPending(Slot::B));
    assert_eq!(
        device.history.outcome,
        OsUpdateState::Installed { os: NEW_OS }
    );
    assert_eq!(
        device.reboot(),
        Boot::Trial {
            slot: Slot::B,
            os: Some(NEW_OS)
        }
    );
}

#[test]
fn a_kept_slot_survives_many_quick_reboots_because_its_tries_are_reset_at_start() {
    let mut device = Device::flashed();
    for _ in 0..20 {
        assert_eq!(device.reboot(), Boot::Kept(Slot::A));
    }

    // Without the reset U-Boot would have switched Slots after three.
    let boot = FakeBoot::flashed();
    let slots: Vec<Slot> = (0..3).map(|_| boot.reboot()).collect();
    assert_eq!(slots, [Slot::A, Slot::A, Slot::B]);
}

#[test]
fn a_boot_environment_reset_during_a_trial_falls_back_as_a_reset_not_a_failure() {
    let mut device = Device::flashed();
    device.install(NEW_OS);
    device.reboot();

    device.boot.damage_env();

    assert_eq!(device.reboot(), Boot::Kept(Slot::A));
    assert_eq!(
        device.history.outcome,
        fell_back(FallbackReason::BootEnvReset)
    );
    assert!(!device.history.failed_before(NEW_OS.sha256));
}

#[test]
fn a_second_update_goes_into_the_slot_not_booted() {
    let mut device = Device::flashed();
    device.install(NEW_OS);
    device.reboot();
    device.confirm(Slot::B, NEW_OS);
    let next = PackageIdentity {
        version: SoftwareVersion::new(0, 3, 0),
        sha256: Sha256Hash([0x3b; 32]),
    };

    assert_eq!(device.install(next), Slot::A);
    assert_eq!(
        device.reboot(),
        Boot::Trial {
            slot: Slot::A,
            os: Some(next)
        }
    );
    // Slot B still names the package that wrote it.
    assert_eq!(boot_vars::BootVars(&device.env()).os(Slot::B), Some(NEW_OS));
}
