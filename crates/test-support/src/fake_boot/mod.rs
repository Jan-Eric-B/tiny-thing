//! A Device's boot for tests ([`FakeBoot`]): the boot environment in memory,
//! the Slots' partitions as files in a temporary folder, the kernel command
//! line and the root the Device booted from, and a [`reboot`](FakeBoot::reboot)
//! that picks the Slot as the Device's U-Boot does (`uboot`, a line-by-line
//! port of its `do_ab_boot`).

mod uboot;

use crate::TempFolder;
use crate::held::{Held, HoldPoint};
use device_daemon::os_update::{BootEnv, EnvWrites, MountedRoot, SlotDevices, SlotPart};
use protocol::Slot;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use uboot::Env;

/// The size of each fake `boot_<x>` partition.
pub const FAKE_BOOT_PARTITION: usize = 64 * 1024;
/// The size of each fake `root_<x>` partition.
pub const FAKE_ROOT_PARTITION: usize = 256 * 1024;

/// A Device's boot for tests ([module docs](self)). Clones share it.
#[derive(Debug, Clone)]
pub struct FakeBoot {
    folder: Arc<TempFolder>,
    state: Arc<Mutex<State>>,
    /// Where reads of the boot environment wait ([`FakeBoot::hold_env_reads`]).
    reads: HoldPoint,
    /// Where writes of the boot environment wait ([`FakeBoot::hold_env_writes`]).
    writes: HoldPoint,
}

#[derive(Debug)]
struct State {
    /// `uboot.env`; `None`: missing or damaged.
    env: Option<Env>,
    booted: Slot,
    /// The TinyThing OS version in each Slot (A, B), which os-release
    /// states once it booted.
    versions: [String; 2],
    /// How many writes through [`BootEnv::write`] changed the boot
    /// environment.
    writes: usize,
    /// How many writes through [`BootEnv::write`] fail from now on.
    failing_writes: usize,
}

impl FakeBoot {
    /// A Device just Flashed (the image's environment, which names no Slot;
    /// partitions of [`FAKE_BOOT_PARTITION`] and [`FAKE_ROOT_PARTITION`]
    /// zero bytes) and powered on once: Slot A booted.
    pub fn flashed() -> Self {
        let folder = TempFolder::new("fake-boot");
        std::fs::create_dir(folder.path().join("partitions")).unwrap();
        let boot = Self {
            folder: Arc::new(folder),
            state: Arc::new(Mutex::new(State {
                env: Some(uboot::default_env()),
                booted: Slot::A,
                versions: [FLASHED_VERSION.to_owned(), FLASHED_VERSION.to_owned()],
                writes: 0,
                failing_writes: 0,
            })),
            reads: HoldPoint::default(),
            writes: HoldPoint::default(),
        };
        boot.zero_partitions();
        boot.reboot();
        boot
    }

    /// Every partition zeros.
    fn zero_partitions(&self) {
        for slot in [Slot::A, Slot::B] {
            for (part, size) in [
                (SlotPart::Boot, FAKE_BOOT_PARTITION),
                (SlotPart::Root, FAKE_ROOT_PARTITION),
            ] {
                std::fs::write(self.partition(part, slot), vec![0; size]).unwrap();
            }
        }
    }

    /// Flashes the Device again (the image's environment, both Slots
    /// [`FLASHED_VERSION`] and their partitions zeros, as [`flashed`](Self::flashed)
    /// makes them) and powers it on: Slot A booted. What is not on the Slots
    /// or in the boot environment (the data partition) stays.
    pub fn flash(&self) -> Slot {
        {
            let mut state = self.state();
            state.env = Some(uboot::default_env());
            state.versions = [FLASHED_VERSION.to_owned(), FLASHED_VERSION.to_owned()];
        }
        self.zero_partitions();
        self.reboot()
    }

    /// The TinyThing OS in `slot` is `version` from now on: its os-release
    /// states it once `slot` boots.
    pub fn set_os_version(&self, slot: Slot, version: &str) {
        self.state().versions[slot_index(slot)] = version.to_owned();
    }

    /// Holds every read of the boot environment until the returned guard is
    /// dropped: a Device daemon's start waits there.
    pub fn hold_env_reads(&self) -> Held {
        self.reads.hold()
    }

    /// Holds every write of the boot environment through [`BootEnv::write`]
    /// until the returned guard is dropped: a Device daemon's step waits
    /// there, as in a slow `fw_setenv`.
    pub fn hold_env_writes(&self) -> Held {
        self.writes.hold()
    }

    /// The next `count` writes through [`BootEnv::write`] fail, writing
    /// nothing, as a `fw_setenv` that fails does.
    pub fn fail_env_writes(&self, count: usize) {
        self.state().failing_writes = count;
    }

    /// How many writes through [`BootEnv::write`] (the Device daemon's, not
    /// a test's [`set`](Self::set)) have changed the boot environment.
    pub fn env_writes(&self) -> usize {
        self.state().writes
    }

    /// The booted OS's os-release file.
    pub fn os_release_path(&self) -> PathBuf {
        self.folder.path().join("os-release")
    }

    /// Powers the Device off and on: U-Boot boots the Slot its `ab_boot`
    /// picks, which this returns, and the kernel command line and the
    /// mounted root follow.
    pub fn reboot(&self) -> Slot {
        let mut state = self.state();
        let slot = uboot::power_on(&mut state.env);
        state.booted = slot;
        let letter = uboot::letter(slot);
        std::fs::write(
            self.cmdline_path(),
            format!("root=PARTLABEL=root_{letter} ro rootwait superbird.slot={letter}\n"),
        )
        .unwrap();
        let root = self.partition(SlotPart::Root, slot);
        std::fs::write(self.root_record_path(), root.to_string_lossy().as_bytes()).unwrap();
        std::fs::write(
            self.os_release_path(),
            format!(
                "ID=tinything\nVERSION_ID=\"{}\"\n",
                state.versions[slot_index(slot)]
            ),
        )
        .unwrap();
        slot
    }

    /// The Slot the last boot booted.
    pub fn booted(&self) -> Slot {
        self.state().booted
    }

    /// The boot environment; `None` while it is damaged.
    pub fn env(&self) -> Option<BTreeMap<String, String>> {
        self.state().env.clone()
    }

    /// Writes `vars` as `fw_setenv` would (an empty value deletes), all at
    /// once; fails, writing nothing, while the boot environment is damaged.
    /// What [`BootEnv::write`] does.
    pub fn write_vars(&self, vars: &[(&str, &str)]) -> io::Result<()> {
        write_into(&mut self.state(), &vars.iter().copied().collect())
    }

    /// Sets `vars` for a test's setup, as [`write_vars`](Self::write_vars)
    /// does; a damaged boot environment is left as it is.
    pub fn set(&self, vars: &[(&str, &str)]) {
        let _ = self.write_vars(vars);
    }

    /// Damages `uboot.env` (its CRC no longer matches): Linux can neither
    /// read nor write it, and U-Boot boots from its default environment.
    pub fn damage_env(&self) {
        self.state().env = None;
    }

    /// The Slot devices of this fake, for a Device daemon.
    pub fn slot_devices(&self) -> SlotDevices {
        SlotDevices::new(
            self.partitions_path(),
            self.cmdline_path(),
            MountedRoot::RecordedIn(self.root_record_path()),
        )
    }

    /// The folder of the partition files `boot_a` .. `root_b`.
    pub fn partitions_path(&self) -> PathBuf {
        self.folder.path().join("partitions")
    }

    /// The file with the kernel command line.
    pub fn cmdline_path(&self) -> PathBuf {
        self.folder.path().join("cmdline")
    }

    /// The file naming the root partition the last boot mounted
    /// ([`MountedRoot::RecordedIn`]).
    pub fn root_record_path(&self) -> PathBuf {
        self.folder.path().join("mounted-root")
    }

    /// The file of `slot`'s `part`.
    pub fn partition(&self, part: SlotPart, slot: Slot) -> PathBuf {
        self.slot_devices().partition(part, slot)
    }

    /// The folder everything is in.
    pub fn folder(&self) -> &Path {
        self.folder.path()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The version os-release states in a Slot that a Flash wrote.
pub const FLASHED_VERSION: &str = "0.1.0";

/// Writes `writes` into `state`'s boot environment, all at once; fails,
/// writing nothing, while it is damaged.
fn write_into(state: &mut State, writes: &EnvWrites) -> io::Result<()> {
    let env = state
        .env
        .as_mut()
        .ok_or_else(|| io::Error::other("Cannot read environment"))?;
    writes.apply_to(env);
    Ok(())
}

fn slot_index(slot: Slot) -> usize {
    match slot {
        Slot::A => 0,
        Slot::B => 1,
    }
}

impl BootEnv for FakeBoot {
    fn read(&self) -> io::Result<BTreeMap<String, String>> {
        self.reads.pass();
        self.env()
            .ok_or_else(|| io::Error::other("Cannot read environment"))
    }

    fn write(&self, writes: &EnvWrites) -> io::Result<()> {
        self.writes.pass();
        let mut state = self.state();
        if state.failing_writes > 0 {
            state.failing_writes -= 1;
            return Err(io::Error::other("the fake fw_setenv failed"));
        }
        write_into(&mut state, writes)?;
        state.writes += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flashed_device_boots_slot_a_with_a_try_burnt() {
        let boot = FakeBoot::flashed();

        assert_eq!(boot.booted(), Slot::A);
        assert_eq!(boot.env().unwrap()["slot_a_tries"], "2");
        assert_eq!(
            std::fs::read_to_string(boot.cmdline_path()).unwrap(),
            "root=PARTLABEL=root_a ro rootwait superbird.slot=a\n"
        );
        assert_eq!(
            std::fs::read(boot.partition(SlotPart::Root, Slot::B))
                .unwrap()
                .len(),
            FAKE_ROOT_PARTITION
        );
    }

    #[test]
    fn the_slot_devices_name_the_fakes_partitions_and_the_root_it_booted() {
        let boot = FakeBoot::flashed();
        boot.set(&[("slot_active", "b")]);
        boot.reboot();

        let devices = boot.slot_devices();

        assert_eq!(
            devices.partition(SlotPart::Boot, Slot::A),
            boot.partition(SlotPart::Boot, Slot::A)
        );
        assert_eq!(
            std::fs::read_to_string(boot.root_record_path()).unwrap(),
            boot.partition(SlotPart::Root, Slot::B).to_string_lossy()
        );
    }

    #[test]
    fn a_damaged_environment_is_neither_read_nor_written_and_boots_slot_a() {
        let boot = FakeBoot::flashed();
        boot.set(&[("slot_active", "b")]);
        assert_eq!(boot.reboot(), Slot::B);
        boot.damage_env();

        assert!(boot.read().is_err());
        assert!(
            boot.write(&EnvWrites::from([("slot_active", "b")]))
                .is_err()
        );
        assert_eq!(boot.reboot(), Slot::A);
        assert!(boot.read().is_ok());
    }

    #[test]
    fn writes_are_set_together_and_an_empty_value_deletes() {
        let boot = FakeBoot::flashed();
        boot.set(&[("tt_trial", "b")]);

        boot.write(&EnvWrites::from([("slot_active", "b"), ("tt_trial", "")]))
            .unwrap();

        let env = boot.env().unwrap();
        assert_eq!(env["slot_active"], "b");
        assert!(!env.contains_key("tt_trial"));
    }
}
