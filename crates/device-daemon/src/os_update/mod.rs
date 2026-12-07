//! OS updates on the Device daemon's side: the parts that decide (pure) and
//! the adapters to the Device; the runner that drives them comes later
//! (ticket 14).
//!
//! - [`BootEnv`] ([`FwEnv`] on the Device): U-Boot's boot environment, which
//!   decides the Slot that boots; `boot_vars` reads it as U-Boot does and
//!   makes the changes: switch to a new Slot, Confirm, give up, keep.
//! - [`SlotDevices`]: which Slot booted (`Booted`), and the Slots'
//!   partitions, which an OS update streams into and reads back; only the
//!   Slot not booted (`Inactive`) can be written.
//! - `history`: the `state` file, where the last OS update has got to and
//!   which packages failed.
//! - `steps`: each step of an OS update as a `Change` to the history and
//!   the boot environment, and `Change::apply`, the one order every change
//!   is persisted in: the history first, then the boot environment.
//! - `after_boot`: at every start, from the boot environment, the booted
//!   Slot and the history, whether the booted Slot is on trial or kept, and
//!   the change that finishes whatever step was cut short. It replaces
//!   yocto-superbird's `superbird-slot-ok`: a kept Slot gets fresh tries at
//!   every start, a Slot on trial only with its Confirm.
//! - `confirm`: the Confirm rule, the App trial rule for any Device app plus
//!   the Tray port bound.
//!
//! What the runner must do, so that a Device daemon stopped (or a power
//! loss) at any point is put right by `after_boot` at its next start:
//!
//! 1. Persist only through `Change::apply`, never the history or the boot
//!    environment on its own; after an error, apply the same change again
//!    or start over with `after_boot`.
//! 2. Begin: `steps::before_writing`, then stream into the `Inactive` Slot
//!    (the boot partition's tail zeroed), read back both partitions and the
//!    zero tail, then `steps::switch`, then reboot.
//! 3. At every start, before anything else touches the OS update:
//!    `AppHealth::follow`, then any restart of the Device app, then read the
//!    history and the boot environment, `after_boot`, apply its change, and
//!    only then act on its `Boot`: `RebootPending` reboots, `Trial` starts
//!    `ConfirmRule::start(now, port_bound, current)` (`current` only if no
//!    restart was asked for), `Kept` and `Unknown` touch nothing more.
//! 4. The Confirm rule's verdict: `steps::confirm`, or `steps::give_up`
//!    then reboot.
//! 5. Run every `BootEnv` call, `Change::apply` and the read-back off the
//!    Device daemon's thread (`spawn_blocking`).
#![cfg_attr(not(test), expect(dead_code, reason = "wired by the OS update runner"))]

mod after_boot;
mod boot_env;
mod boot_vars;
mod confirm;
mod history;
#[cfg(test)]
mod sequences;
mod slots;
mod steps;

pub use boot_env::{BootEnv, FW_TIMEOUT, FwEnv};
pub use boot_vars::EnvWrites;
pub use slots::{MountedRoot, SlotDevices, SlotPart};
