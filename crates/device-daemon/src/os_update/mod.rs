//! OS updates on the Device daemon's side: the parts that decide (pure) and
//! the adapters to the Device; the runner that drives them comes later
//! (ticket 14).
//!
//! - [`BootEnv`] ([`FwEnv`] on the Device): U-Boot's boot environment, which
//!   decides the Slot that boots; `boot_vars` reads it as U-Boot does and
//!   makes the changes: switch to a new Slot, Confirm, give up, keep.
//! - [`SlotDevices`]: which Slot booted, and the Slots' partitions, which an
//!   OS update streams into and reads back past the page cache.
//! - `after_boot`: at every start, from the boot environment, the booted
//!   Slot and the history (`history`, the `state` file), whether the booted
//!   Slot is on trial or kept, and what changes. It replaces
//!   yocto-superbird's `superbird-slot-ok`: a kept Slot gets fresh tries at
//!   every start, a Slot on trial only with its Confirm.
//! - `confirm`: the Confirm rule, the App trial rule for any Device app plus
//!   the Tray port bound.
//!
//! The order the runner must keep, so that a Device daemon stopped between
//! two steps is put right by `after_boot` at its next start: switch (boot
//! environment, then history Installed, then reboot); Confirm (boot
//! environment, then history); give up (history, then boot environment,
//! then reboot).
#![cfg_attr(not(test), expect(dead_code, reason = "wired by the OS update runner"))]

mod after_boot;
mod boot_env;
mod boot_vars;
mod confirm;
mod history;
#[cfg(test)]
mod sequences;
mod slots;

pub use boot_env::{BootEnv, FwEnv};
pub use boot_vars::EnvWrites;
pub use slots::{MountedRoot, SlotDevices, SlotPart};
