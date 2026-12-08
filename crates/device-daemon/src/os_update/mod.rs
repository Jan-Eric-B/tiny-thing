//! OS updates on the Device daemon's side: the parts that decide (pure), the
//! adapters to the Device, and what drives them.
//!
//! - [`OsUpdates`] (`updates`): a cheap handle each Tray app connection uses
//!   to check a BeginOs (signature, trusted key, hardware, the images fit the
//!   partitions, busy, failed before) and to take each step; the runner
//!   publishes how far OS updates are (`Phase`). App and OS updates refuse
//!   each other's Begin as busy (`update_kinds`).
//! - `receive`: one connection's transfer, streamed straight into the
//!   inactive Slot's partitions.
//! - `runner`: gets ready at start, then reads each package written whole
//!   back, switches Slots and reboots ([`Rebooter`]).
//! - [`BootEnv`] ([`FwEnv`] on the Device): U-Boot's boot environment, which
//!   decides the Slot that boots; `boot_vars` reads it as U-Boot does and
//!   makes the changes: switch to a new Slot, Confirm, give up, keep.
//! - [`SlotDevices`]: which Slot booted (`Booted`), and the Slots'
//!   partitions, which an OS update streams into and reads back; only the
//!   Slot not booted (`Inactive`) can be written.
//! - `history`: where the last OS update has got to and which packages
//!   failed, kept in a [`HistoryStorage`] ([`HistoryFolder`] on the Device:
//!   the `state` file).
//! - `steps`: each step of an OS update as a `Change` to the history and
//!   the boot environment, and `Change::apply`, the one order every change
//!   is persisted in: the history first, then the boot environment.
//! - `after_boot`: at every start, from the boot environment, the booted
//!   Slot and the history, whether the booted Slot is on trial or kept, and
//!   the change that finishes whatever step was cut short. It replaces
//!   yocto-superbird's `superbird-slot-ok`: a kept Slot gets fresh tries at
//!   every start, a Slot on trial only with its Confirm.
//! - `confirm`: the Confirm rule, the App trial rule for any Device app (the
//!   Tray port is bound before the Device daemon runs), leaving out the
//!   links of a Device app the start restarted.
//!
//! What the runner must do, so that a Device daemon stopped (or a power
//! loss) at any point is put right by `after_boot` at its next start:
//!
//! 1. Persist only through `Change::apply` (in `OsUpdates::take_step`),
//!    never the history or the boot environment on its own; after an error,
//!    apply the same change again or start over with `after_boot`. A
//!    Begin's `before_writing` that fails is applied again by the runner,
//!    behind `Phase::Preparing`, before the refusal is reported.
//! 2. Begin: `steps::before_writing`, then stream into the `Inactive` Slot
//!    (the boot partition's tail zeroed), read back both partitions and the
//!    zero tail, then `steps::switch`, then reboot.
//! 3. At every start, before anything else touches the OS update:
//!    `AppHealth::follow`, then read the history and the boot environment,
//!    `after_boot` (reading the booted Slot back before it puts a trial back
//!    that a reset boot environment lost), apply its change, and only then
//!    act on its `Boot`: `RebootPending` reboots, `Kept` touches nothing
//!    more, `Trial` waits until App updates have restarted the Device app at
//!    start or got ready without, then starts
//!    `ConfirmRule::start(now, current, restarted)`, which leaves out the
//!    links older than that restart (`AppHealth::next_link` before it). The
//!    boot is decided whatever App updates do; a Slot that cannot be told
//!    refuses OS updates and decides nothing.
//! 4. The Confirm rule's verdict: `steps::confirm`, or `steps::give_up`
//!    then reboot.
//! 5. Run every `BootEnv` call, `Change::apply` and the read-back off the
//!    Device daemon's thread (`spawn_blocking`), and never wait on the
//!    history's lock there: a step holds it while it writes the boot
//!    environment (up to `FW_TIMEOUT`); the Device daemon's thread reads the
//!    history the gate publishes.
//!
//! The status's `os` (the version and image kind os-release states, and
//! the package `tt_os_<booted>` names) is published together with the `os_update` the
//! start decided, never before it: a Tray app sends nothing while `os` is
//! unknown, and would take an Idle shown with it for a Device with no update
//! under way. A Begin sent before that is refused as busy, and the Tray app
//! sends it again later.

mod after_boot;
mod boot_env;
mod boot_vars;
mod confirm;
mod history;
mod os_release;
mod rebooter;
pub(crate) mod receive;
mod runner;
#[cfg(test)]
mod sequences;
mod slots;
mod steps;
mod updates;

pub use boot_env::{BootEnv, FW_TIMEOUT, FwEnv};
pub use boot_vars::EnvWrites;
pub use history::{HistoryFolder, HistoryStorage};
pub use rebooter::{NoRebooter, Rebooter, SystemdRebooter};
pub use slots::{MountedRoot, SlotDevices, SlotPart};
pub use updates::{OsUpdateConfig, OsUpdates};

pub(crate) use runner::{Runner, Start};
