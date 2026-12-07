//! The steps of an OS update that change what boots, each a pure [`Change`],
//! and the one order every change is persisted in ([`Change::apply`]): the
//! history first, then the boot environment.
//!
//! Why that order: the history is one file replaced by a rename, so it is
//! either the old or the new one; the boot environment is one `uboot.env`
//! that a power loss during `fw_setenv` can leave damaged, and U-Boot then
//! boots its default environment (Slot A, no trial). Saved first, the
//! history always knows the step that was under way, and
//! [`after_boot`](super::after_boot::after_boot) finishes it, or takes it
//! back safely, from whatever the boot environment holds: the old variables,
//! the new ones, or U-Boot's defaults. The crash-point sweep in `sequences`
//! cuts every write of every step short and checks the end; the Device
//! daemon's `os_update` tests (`power_loss`) do it again through the runner,
//! the transfer and the start themselves.
//!
//! The steps, in the order an OS update takes them:
//!
//! 1. [`before_writing`]: before the first byte goes into the Slot not
//!    booted.
//! 2. [`switch`]: once the Slot is written and read back; then reboot.
//! 3. At every start: [`after_boot`](super::after_boot::after_boot), then
//!    what it says.
//! 4. [`confirm`] or [`give_up`] (then reboot), as the Confirm rule says.

use crate::os_update::boot_env::BootEnv;
use crate::os_update::boot_vars::{self, EnvWrites};
use crate::os_update::history::{OsHistory, OsImages};
use crate::os_update::slots::{Booted, Inactive};
use protocol::{FallbackReason, PackageIdentity};
use std::io;

/// The booted Slot on trial, and the package that wrote it if anything
/// says: what [`confirm`] and [`give_up`] act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OnTrial {
    pub(crate) slot: Booted,
    pub(crate) os: Option<PackageIdentity>,
}

/// What one step changes: the history from now on, and the boot
/// environment's variables to write. Persisted only by [`apply`](Self::apply).
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "a change does nothing until it is applied"]
pub(crate) struct Change {
    history: OsHistory,
    /// The history differs from the one before.
    history_changed: bool,
    writes: EnvWrites,
}

impl Change {
    pub(super) fn new(before: &OsHistory, history: OsHistory, writes: EnvWrites) -> Self {
        Self {
            history_changed: history != *before,
            history,
            writes,
        }
    }

    /// The history from now on.
    #[cfg(test)]
    pub(crate) fn history(&self) -> &OsHistory {
        &self.history
    }

    /// The boot environment's variables to write.
    pub(crate) fn writes(&self) -> &EnvWrites {
        &self.writes
    }

    /// Persists the change: saves the history (`save_history`, which must
    /// have it on disk when it returns) if it changed, and only then writes
    /// the boot environment, if anything changes there. The history from now
    /// on, once both are done.
    ///
    /// On an error some of it may be done: apply the same change again, or
    /// start over with `after_boot` (a restart does), which finishes it.
    /// Both take the step again from what is on disk, so neither makes
    /// anything worse.
    ///
    /// Both calls block (a file sync, a `fw_setenv`): the runner applies a
    /// change off the Device daemon's thread (`spawn_blocking`).
    pub(crate) fn apply(
        self,
        save_history: impl FnOnce(&OsHistory) -> io::Result<()>,
        env: &dyn BootEnv,
    ) -> io::Result<OsHistory> {
        if self.history_changed {
            save_history(&self.history)?;
        }
        if !self.writes.is_empty() {
            env.write(&self.writes)?;
        }
        Ok(self.history)
    }
}

/// Before an OS update writes into `slot`: U-Boot boots the booted Slot
/// whatever happens, `slot` names no package, and the history no longer
/// says `slot` holds the last update's package.
pub(crate) fn before_writing(history: &OsHistory, slot: Inactive) -> Change {
    let next = if history.last_in(slot.slot()).is_some() {
        history.idle()
    } else {
        history.clone()
    };
    Change::new(history, next, boot_vars::before_writing(slot))
}

/// The switch to `slot`, written with `os` (made of `images`) and read
/// back: it boots next, on trial. The Device reboots once it is applied.
pub(crate) fn switch(
    history: &OsHistory,
    slot: Inactive,
    os: PackageIdentity,
    images: OsImages,
) -> Change {
    Change::new(
        history,
        history.switching(os, slot.slot()).with_images(images),
        boot_vars::switch_to(slot, os),
    )
}

/// The Confirm of the Slot on `trial`: kept from now on.
pub(crate) fn confirm(history: &OsHistory, trial: OnTrial) -> Change {
    let next = trial.os.map_or_else(
        || history.clone(),
        |os| history.confirmed(os, trial.slot.slot()),
    );
    Change::new(history, next, boot_vars::confirm(trial.slot))
}

/// The give-up of the Slot on `trial` (its Device app failed the Confirm
/// rule): the other Slot boots next. The Device reboots once it is applied.
pub(crate) fn give_up(history: &OsHistory, trial: OnTrial) -> Change {
    let next = trial.os.map_or_else(
        || history.clone(),
        |os| history.fell_back(os, trial.slot.slot(), FallbackReason::AppUnhealthy),
    );
    Change::new(history, next, boot_vars::give_up(trial.slot))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::os_update::history::OsOutcome;
    use os_package::Part;
    use protocol::{Sha256Hash, Slot, SoftwareVersion};
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    const OS: PackageIdentity = PackageIdentity {
        version: SoftwareVersion::new(0, 2, 0),
        sha256: Sha256Hash([0x2a; 32]),
    };

    const IMAGES: OsImages = OsImages {
        boot: Part {
            len: 1,
            sha256: Sha256Hash([1; 32]),
        },
        root: Part {
            len: 2,
            sha256: Sha256Hash([2; 32]),
        },
    };

    /// A boot environment that notes each write in a shared log.
    #[derive(Debug, Default)]
    struct LoggedEnv {
        log: Mutex<Vec<String>>,
        fail: bool,
    }

    impl BootEnv for LoggedEnv {
        fn read(&self) -> io::Result<BTreeMap<String, String>> {
            Ok(BTreeMap::new())
        }

        fn write(&self, writes: &EnvWrites) -> io::Result<()> {
            let vars: Vec<String> = writes
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect();
            self.log
                .lock()
                .unwrap()
                .push(format!("env {}", vars.join(" ")));
            if self.fail {
                Err(io::Error::other("Cannot write environment"))
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn a_change_saves_the_history_before_it_writes_the_boot_environment() {
        let env = LoggedEnv::default();
        let saved = RefCell::new(None);
        let change = switch(
            &OsHistory::default(),
            Booted::assume(Slot::A).inactive(),
            OS,
            IMAGES,
        );

        let history = change
            .apply(
                |history| {
                    assert!(
                        env.log.lock().unwrap().is_empty(),
                        "the history comes first"
                    );
                    *saved.borrow_mut() = Some(history.clone());
                    Ok(())
                },
                &env,
            )
            .unwrap();

        assert_eq!(
            history.outcome,
            OsOutcome::Switching {
                os: OS,
                slot: Slot::B
            }
        );
        assert_eq!(saved.into_inner(), Some(history));
        assert_eq!(env.log.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_history_that_cannot_be_saved_leaves_the_boot_environment_alone() {
        let env = LoggedEnv::default();
        let change = switch(
            &OsHistory::default(),
            Booted::assume(Slot::A).inactive(),
            OS,
            IMAGES,
        );

        let error = change
            .apply(|_| Err(io::Error::other("read-only")), &env)
            .unwrap_err();

        assert_eq!(error.to_string(), "read-only");
        assert!(env.log.lock().unwrap().is_empty());
    }

    #[test]
    fn an_unchanged_history_is_not_saved_and_no_writes_touch_no_environment() {
        let env = LoggedEnv {
            fail: true,
            ..LoggedEnv::default()
        };
        let history = OsHistory::default();
        let change = Change::new(&history, history.clone(), EnvWrites::default());

        let after = change
            .apply(|_| panic!("saved an unchanged history"), &env)
            .unwrap();

        assert_eq!(after, history);
        assert!(env.log.lock().unwrap().is_empty());
    }

    #[test]
    fn a_boot_environment_that_cannot_be_written_fails_the_change_after_the_history() {
        let env = LoggedEnv {
            fail: true,
            ..LoggedEnv::default()
        };
        let trial = OnTrial {
            slot: Booted::assume(Slot::B),
            os: Some(OS),
        };
        let mut saved = None;

        let result = give_up(&OsHistory::default().on_trial(OS, Slot::B), trial).apply(
            |history| {
                saved = Some(history.clone());
                Ok(())
            },
            &env,
        );

        assert!(result.is_err());
        assert_eq!(
            saved.map(|history| history.outcome),
            Some(OsOutcome::FellBack {
                os: OS,
                slot: Slot::B,
                reason: FallbackReason::AppUnhealthy
            })
        );
    }

    #[test]
    fn writing_into_the_slot_of_the_last_update_forgets_its_outcome() {
        let fell_back = OsHistory::default().fell_back(OS, Slot::B, FallbackReason::AppUnhealthy);
        let into_b = Booted::assume(Slot::A).inactive();
        let into_a = Booted::assume(Slot::B).inactive();

        let change = before_writing(&fell_back, into_b);
        assert_eq!(change.history().outcome, OsOutcome::Idle);
        // Still refused as failed.
        assert!(change.history().failed_before(OS.sha256));

        assert_eq!(before_writing(&fell_back, into_a).history(), &fell_back);
    }

    #[test]
    fn a_trial_of_an_unknown_package_changes_only_the_boot_environment() {
        let history = OsHistory::default();
        let trial = OnTrial {
            slot: Booted::assume(Slot::A),
            os: None,
        };

        for change in [confirm(&history, trial), give_up(&history, trial)] {
            assert_eq!(change.history(), &history);
            assert!(!change.writes().is_empty());
        }
    }
}
