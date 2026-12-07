//! What the Device daemon makes of a boot, once at every start: from the
//! boot environment, the Slot that booted and the [`OsHistory`], whether the
//! booted Slot is on trial or kept, and the [`Change`] to the history and
//! the boot environment. Pure; the runner applies the change
//! ([`Change::apply`]: the history first) and then acts on the [`Boot`].
//!
//! The table ([`after_boot`]), `b` the booted Slot, `o` the other one, "b's
//! package" the one `tt_os_b` names, else the last update's if it wrote b:
//!
//! | booted  | `tt_trial` | also                                                | [`Boot`]           | writes             | history                                            |
//! |---------|------------|-----------------------------------------------------|--------------------|--------------------|----------------------------------------------------|
//! | unknown | any        |                                                     | `Unknown`          | none               | unchanged                                          |
//! | b       | b          | `slot_active` is o (a give-up, before its reboot)   | `RebootPending(o)` | give b up          | FellBack (its reason, else AppUnhealthy)           |
//! | b       | b          | the history Confirmed b's package                   | `Kept(b)`          | keep               | unchanged                                          |
//! | b       | b          | the history gave b's package up (not BootEnvReset)  | `RebootPending(o)` | give b up          | unchanged                                          |
//! | b       | b          | otherwise                                           | `Trial(b)`         | none               | Trial                                              |
//! | b       | o          | `slot_active` is o, o has tries (a switch)          | `RebootPending(o)` | none               | Switching                                          |
//! | b       | o          | otherwise (o ran out of tries, or was given up)     | `Kept(b)`          | keep               | FellBack (its reason, else NeverConfirmed), failed |
//! | b       | o          | the same, but nothing names o's package             | as with none       | as with none       | as with none                                       |
//! | b       | none       | the last update wrote b and is Confirmed            | `Kept(b)`          | keep               | unchanged                                          |
//! | b       | none       | the last update wrote b, not Confirmed, b holds it  | `Trial(b)`         | the trial back     | Trial                                              |
//! | b       | none       | the same, but b does not hold it (Flashed since)    | `Kept(b)`          | keep               | Idle                                               |
//! | b       | none       | the last update wrote o, switching or on trial      | `Kept(b)`          | keep               | FellBack BootEnvReset, not failed                  |
//! | b       | none       | the last update wrote o and is Confirmed            | `Kept(b)`          | keep               | Idle                                               |
//! | b       | none       | otherwise                                           | `Kept(b)`          | keep               | unchanged                                          |
//!
//! "keep": `slot_active=b slot_b_tries=3 tt_trial=`; "the trial back":
//! `slot_active=b tt_trial=b tt_os_b=<package>`. A variable already as
//! written is not written; a `tt_trial` that names no Slot counts as none.
//! Without a package to name, the history stays as it is. "b holds it": b
//! reads back as that package, which the caller checks (`holds`) for that
//! row only. A Flash resets the boot environment but leaves the history on
//! the data partition, so without the check a freshly Flashed OS would go on
//! trial under the name of a package it is not.
//!
//! Most rows finish a step that a stopped Device daemon or a power loss cut
//! short: every step saves the history before it writes the boot environment
//! ([`steps`](super::steps)), so the history may be one step ahead of the
//! boot environment, never behind. A give-up or a Confirm whose write did
//! not happen is done again; a switch or give-up whose reboot did not happen
//! reboots. A boot environment that lost its variables (a power loss during
//! a write leaves `uboot.env` damaged, and U-Boot boots its defaults: Slot A,
//! no trial) is read against the history: a Slot booted with the last
//! update's package that was never Confirmed goes on trial again, whatever
//! the history says about it, so nothing unconfirmed is ever kept; and the
//! other Slot (the one kept before the update) is simply kept.

use crate::os_update::boot_vars::{self, BootVars, EnvWrites};
use crate::os_update::history::{OsHistory, OsOutcome};
use crate::os_update::slots::Booted;
use crate::os_update::steps::{Change, OnTrial};
use protocol::{FallbackReason, PackageIdentity, Slot};
use std::collections::BTreeMap;

/// What a boot is, for the Device daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Boot {
    /// Which Slot booted is not known: nothing may be changed, nothing
    /// Confirmed.
    Unknown,
    /// The booted Slot is kept: no trial.
    Kept(Booted),
    /// The booted Slot is on trial: start the Confirm rule, then
    /// [`confirm`](super::steps::confirm) or
    /// [`give_up`](super::steps::give_up).
    Trial(OnTrial),
    /// The boot environment has the next boot go to this Slot (a switch or a
    /// give-up done, the reboot not): reboot.
    RebootPending(Slot),
}

/// What [`after_boot`] decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AfterBoot {
    pub(crate) boot: Boot,
    /// To apply before acting on [`boot`](Self::boot).
    pub(crate) change: Change,
}

/// The table in the [module docs](self). `holds` says whether the booted
/// Slot reads back as a package; it is asked at most once, only for the row
/// that would put a trial back, and may take long (a read of both images).
pub(crate) fn after_boot(
    env: &BTreeMap<String, String>,
    booted: Option<Booted>,
    history: &OsHistory,
    holds: impl FnOnce(PackageIdentity) -> bool,
) -> AfterBoot {
    let vars = BootVars(env);
    let Some(booted) = booted else {
        return AfterBoot {
            boot: Boot::Unknown,
            change: Change::new(history, history.clone(), EnvWrites::default()),
        };
    };
    let (boot, next, writes) = match vars.trial() {
        Some(trial) if trial == booted.slot() => trial_here(vars, booted, history),
        Some(_) => trial_there(vars, booted, history, holds),
        None => no_trial(booted, history, holds),
    };
    // A kept Slot is on no trial: of another Slot that has ended, or a
    // `tt_trial` that names none.
    let writes = match boot {
        Boot::Kept(_) => boot_vars::and_end_trial(writes),
        _ => writes,
    };
    AfterBoot {
        boot,
        change: Change::new(history, next, writes.unless_set(vars)),
    }
}

/// `tt_trial` names the booted Slot.
fn trial_here(
    vars: BootVars<'_>,
    booted: Booted,
    history: &OsHistory,
) -> (Boot, OsHistory, EnvWrites) {
    let here = booted.slot();
    let os = vars.os(here).or(history.last_in(here));
    let other = boot_vars::other(here);
    if vars.active() == other {
        let next = os.map_or_else(
            || history.clone(),
            |os| history.fell_back_or(os, here, FallbackReason::AppUnhealthy),
        );
        // Written as a whole already, unless something else changed the
        // tries since.
        return (Boot::RebootPending(other), next, boot_vars::give_up(booted));
    }
    let same = |last: PackageIdentity| os.is_some_and(|os| os.sha256 == last.sha256);
    match history.outcome {
        OsOutcome::Confirmed { os: last, slot } if slot == here && same(last) => {
            (Boot::Kept(booted), history.clone(), boot_vars::keep(booted))
        }
        OsOutcome::FellBack {
            os: last,
            slot,
            reason,
        } if slot == here && same(last) && reason != FallbackReason::BootEnvReset => (
            Boot::RebootPending(other),
            history.clone(),
            boot_vars::give_up(booted),
        ),
        _ => (
            Boot::Trial(OnTrial { slot: booted, os }),
            os.map_or_else(|| history.clone(), |os| history.on_trial(os, here)),
            EnvWrites::default(),
        ),
    }
}

/// `tt_trial` names the other Slot.
fn trial_there(
    vars: BootVars<'_>,
    booted: Booted,
    history: &OsHistory,
    holds: impl FnOnce(PackageIdentity) -> bool,
) -> (Boot, OsHistory, EnvWrites) {
    let there = boot_vars::other(booted.slot());
    let os = vars.os(there).or(history.last_in(there));
    if vars.active() == there && vars.tries(there) > 0 {
        let next = os.map_or_else(|| history.clone(), |os| history.switching(os, there));
        return (Boot::RebootPending(there), next, EnvWrites::default());
    }
    match os {
        Some(os) => (
            Boot::Kept(booted),
            history.fell_back_or(os, there, FallbackReason::NeverConfirmed),
            boot_vars::keep(booted),
        ),
        // Nothing says what was on trial there: the booted Slot as if no
        // trial were named.
        None => no_trial(booted, history, holds),
    }
}

/// No `tt_trial`: none was ever set, or the boot environment lost it.
fn no_trial(
    booted: Booted,
    history: &OsHistory,
    holds: impl FnOnce(PackageIdentity) -> bool,
) -> (Boot, OsHistory, EnvWrites) {
    let keep = (Boot::Kept(booted), history.clone(), boot_vars::keep(booted));
    let Some((os, slot)) = history.outcome.last() else {
        return keep;
    };
    match history.outcome {
        OsOutcome::Confirmed { .. } if slot == booted.slot() => keep,
        _ if slot == booted.slot() && holds(os) => (
            Boot::Trial(OnTrial {
                slot: booted,
                os: Some(os),
            }),
            history.on_trial(os, slot),
            boot_vars::trial_back(booted, os),
        ),
        // A Flash wrote the booted Slot since: the history is stale.
        _ if slot == booted.slot() => (Boot::Kept(booted), history.idle(), boot_vars::keep(booted)),
        OsOutcome::Switching { .. } | OsOutcome::Trial { .. } => (
            Boot::Kept(booted),
            history.fell_back(os, slot, FallbackReason::BootEnvReset),
            boot_vars::keep(booted),
        ),
        OsOutcome::Confirmed { .. } => {
            (Boot::Kept(booted), history.idle(), boot_vars::keep(booted))
        }
        OsOutcome::FellBack { .. } | OsOutcome::Idle => keep,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{Sha256Hash, SoftwareVersion};

    fn os(byte: u8) -> PackageIdentity {
        PackageIdentity {
            version: SoftwareVersion::new(0, 2, byte.into()),
            sha256: Sha256Hash([byte; 32]),
        }
    }

    /// How `tt_os_<x>` names `os(byte)`.
    fn os_text(byte: u8) -> String {
        format!("0.2.{byte}:{}", format!("{byte:02x}").repeat(32))
    }

    fn env(vars: &[(&str, &str)]) -> BTreeMap<String, String> {
        vars.iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    /// `text` with `{b}` the booted Slot and `{o}` the other one, as U-Boot
    /// names them.
    fn fill(booted: Slot, text: &str) -> String {
        text.replace("{b}", boot_vars::letter(booted))
            .replace("{o}", boot_vars::letter(boot_vars::other(booted)))
    }

    fn filled(booted: Slot, vars: &[(&str, &str)]) -> BTreeMap<String, String> {
        vars.iter()
            .map(|(name, value)| (fill(booted, name), fill(booted, value)))
            .collect()
    }

    /// The booted Slot reads back as any package asked about.
    fn holds(_: PackageIdentity) -> bool {
        true
    }

    /// [`after_boot`] with `vars` ([`fill`]ed) and `booted`, which holds
    /// the package of the last update.
    fn run(booted: Slot, vars: &[(&str, &str)], history: &OsHistory) -> AfterBoot {
        run_with(booted, vars, history, holds)
    }

    /// [`run`], with the booted Slot holding what `holds` says.
    fn run_with(
        booted: Slot,
        vars: &[(&str, &str)],
        history: &OsHistory,
        holds: impl FnOnce(PackageIdentity) -> bool,
    ) -> AfterBoot {
        after_boot(
            &filled(booted, vars),
            Some(Booted::assume(booted)),
            history,
            holds,
        )
    }

    /// `vars` ([`fill`]ed) as writes.
    fn writes(booted: Slot, vars: &[(&str, &str)]) -> EnvWrites {
        let vars = filled(booted, vars);
        vars.iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect()
    }

    fn on_trial(booted: Slot, os: Option<PackageIdentity>) -> Boot {
        Boot::Trial(OnTrial {
            slot: Booted::assume(booted),
            os,
        })
    }

    fn kept(booted: Slot) -> Boot {
        Boot::Kept(Booted::assume(booted))
    }

    const BOTH: [Slot; 2] = [Slot::A, Slot::B];
    const UNHEALTHY: FallbackReason = FallbackReason::AppUnhealthy;
    const NEVER: FallbackReason = FallbackReason::NeverConfirmed;
    const RESET: FallbackReason = FallbackReason::BootEnvReset;

    #[test]
    fn without_knowing_which_slot_booted_nothing_changes() {
        let trial = env(&[
            ("slot_active", "b"),
            ("tt_trial", "b"),
            ("slot_b_tries", "0"),
        ]);
        let kept = env(&[("slot_active", "a"), ("slot_a_tries", "2")]);
        let in_flight = OsHistory::default().on_trial(os(1), Slot::B);
        for env in [trial, kept, BTreeMap::new()] {
            let result = after_boot(&env, None, &in_flight, holds);

            assert_eq!(result.boot, Boot::Unknown);
            assert!(result.change.writes().is_empty());
            assert_eq!(result.change.history(), &in_flight);
        }
    }

    #[test]
    fn the_slot_switched_to_boots_on_trial_and_its_tries_keep_counting() {
        for booted in BOTH {
            for tries in ["2", "1", "0"] {
                let result = run(
                    booted,
                    &[
                        ("slot_active", "{b}"),
                        ("slot_{b}_tries", tries),
                        ("tt_trial", "{b}"),
                        ("tt_os_{b}", &os_text(1)),
                    ],
                    &OsHistory::default().switching(os(1), booted),
                );

                assert_eq!(result.boot, on_trial(booted, Some(os(1))));
                assert!(result.change.writes().is_empty());
                assert_eq!(
                    result.change.history(),
                    &OsHistory::default().on_trial(os(1), booted)
                );
            }
        }
    }

    #[test]
    fn a_trial_without_tt_os_takes_the_last_updates_package_or_none() {
        let vars = [
            ("slot_active", "{b}"),
            ("slot_{b}_tries", "2"),
            ("tt_trial", "{b}"),
        ];
        let switching = OsHistory::default().switching(os(1), Slot::B);

        let result = run(Slot::B, &vars, &switching);
        assert_eq!(result.boot, on_trial(Slot::B, Some(os(1))));

        // The last update went into the other Slot, or there is none.
        for history in [
            OsHistory::default().switching(os(1), Slot::A),
            OsHistory::default(),
        ] {
            let result = run(Slot::B, &vars, &history);
            assert_eq!(result.boot, on_trial(Slot::B, None));
            assert_eq!(result.change.history(), &history);
        }
    }

    #[test]
    fn a_give_up_before_its_reboot_reboots_and_reports_the_app_unhealthy() {
        let vars = [
            ("slot_active", "{o}"),
            ("slot_{o}_tries", "3"),
            ("slot_{b}_tries", "0"),
            ("tt_trial", "{b}"),
            ("tt_os_{b}", &os_text(1)),
        ];
        for booted in BOTH {
            let given_up = OsHistory::default().fell_back(os(1), booted, UNHEALTHY);
            for before in [
                given_up.clone(),
                OsHistory::default().on_trial(os(1), booted),
            ] {
                let result = run(booted, &vars, &before);

                assert_eq!(result.boot, Boot::RebootPending(boot_vars::other(booted)));
                assert!(result.change.writes().is_empty());
                assert_eq!(result.change.history(), &given_up);
            }
        }
    }

    #[test]
    fn a_give_up_whose_write_did_not_happen_gives_up_again() {
        // Its history saved, then the power went: the Slot booted again.
        let vars = [
            ("slot_active", "{b}"),
            ("slot_{b}_tries", "1"),
            ("tt_trial", "{b}"),
            ("tt_os_{b}", &os_text(1)),
        ];
        for booted in BOTH {
            for reason in [UNHEALTHY, NEVER] {
                let given_up = OsHistory::default().fell_back(os(1), booted, reason);

                let result = run(booted, &vars, &given_up);

                assert_eq!(result.boot, Boot::RebootPending(boot_vars::other(booted)));
                assert_eq!(
                    result.change.writes(),
                    &writes(
                        booted,
                        &[
                            ("slot_active", "{o}"),
                            ("slot_{o}_tries", "3"),
                            ("slot_{b}_tries", "0"),
                        ]
                    )
                );
                assert_eq!(result.change.history(), &given_up);
            }
            // Another package fell back there, or not judged: a trial.
            for history in [
                OsHistory::default().fell_back(os(2), booted, UNHEALTHY),
                OsHistory::default().fell_back(os(1), booted, RESET),
            ] {
                assert_eq!(
                    run(booted, &vars, &history).boot,
                    on_trial(booted, Some(os(1)))
                );
            }
        }
    }

    #[test]
    fn a_confirm_whose_write_did_not_happen_is_finished() {
        let vars = [
            ("slot_active", "{b}"),
            ("slot_{b}_tries", "1"),
            ("tt_trial", "{b}"),
            ("tt_os_{b}", &os_text(1)),
        ];
        for booted in BOTH {
            let confirmed = OsHistory::default().confirmed(os(1), booted);

            let result = run(booted, &vars, &confirmed);

            assert_eq!(result.boot, kept(booted));
            assert_eq!(
                result.change.writes(),
                &writes(booted, &[("slot_{b}_tries", "3"), ("tt_trial", "")])
            );
            assert_eq!(result.change.history(), &confirmed);
            // Another package Confirmed there before: a trial.
            assert_eq!(
                run(
                    booted,
                    &vars,
                    &OsHistory::default().confirmed(os(2), booted)
                )
                .boot,
                on_trial(booted, Some(os(1)))
            );
        }
    }

    #[test]
    fn a_switch_before_its_reboot_reboots_into_the_new_slot() {
        let vars = [
            ("slot_active", "{o}"),
            ("slot_{o}_tries", "3"),
            ("slot_{b}_tries", "3"),
            ("tt_trial", "{o}"),
            ("tt_os_{o}", &os_text(1)),
        ];
        for booted in BOTH {
            let other = boot_vars::other(booted);
            for before in [
                OsHistory::default(),
                OsHistory::default().confirmed(os(2), booted),
                OsHistory::default().switching(os(1), other),
            ] {
                let result = run(booted, &vars, &before);

                assert_eq!(result.boot, Boot::RebootPending(other));
                assert!(result.change.writes().is_empty());
                assert_eq!(
                    result.change.history(),
                    &OsHistory::default().switching(os(1), other)
                );
            }
        }
    }

    #[test]
    fn back_on_the_old_slot_after_three_failed_boots_is_never_confirmed() {
        // U-Boot's failover: the new Slot out of tries, the old one active
        // with fresh tries, one burnt.
        let vars = [
            ("slot_active", "{b}"),
            ("slot_{b}_tries", "2"),
            ("slot_{o}_tries", "0"),
            ("tt_trial", "{o}"),
            ("tt_os_{o}", &os_text(1)),
        ];
        for booted in BOTH {
            let other = boot_vars::other(booted);
            for before in [
                OsHistory::default().switching(os(1), other),
                OsHistory::default().on_trial(os(1), other),
            ] {
                let result = run(booted, &vars, &before);

                assert_eq!(result.boot, kept(booted));
                assert_eq!(
                    result.change.writes(),
                    &writes(booted, &[("slot_{b}_tries", "3"), ("tt_trial", "")])
                );
                assert_eq!(
                    result.change.history(),
                    &OsHistory::default().fell_back(os(1), other, NEVER)
                );
                assert!(result.change.history().failed_before(os(1).sha256));
            }
        }
    }

    #[test]
    fn back_on_the_old_slot_after_a_give_up_keeps_the_app_unhealthy_reason() {
        let vars = [
            ("slot_active", "{b}"),
            ("slot_{b}_tries", "2"),
            ("slot_{o}_tries", "0"),
            ("tt_trial", "{o}"),
            ("tt_os_{o}", &os_text(1)),
        ];
        for booted in BOTH {
            let given_up =
                OsHistory::default().fell_back(os(1), boot_vars::other(booted), UNHEALTHY);

            let result = run(booted, &vars, &given_up);

            assert_eq!(result.boot, kept(booted));
            assert_eq!(result.change.history(), &given_up);
        }
    }

    #[test]
    fn a_trial_of_the_other_slot_that_cannot_boot_next_has_ended() {
        // The other Slot named active but out of tries (U-Boot fails over at
        // the next boot), or not active at all.
        let out_of_tries = [
            ("slot_active", "{o}"),
            ("slot_{o}_tries", "0"),
            ("tt_trial", "{o}"),
            ("tt_os_{o}", &os_text(1)),
        ];
        let not_active = [
            ("slot_active", "{b}"),
            ("slot_{o}_tries", "2"),
            ("tt_trial", "{o}"),
            ("tt_os_{o}", &os_text(1)),
        ];
        for booted in BOTH {
            for vars in [&out_of_tries[..], &not_active] {
                let result = run(booted, vars, &OsHistory::default());

                assert_eq!(result.boot, kept(booted));
                assert_eq!(result.change.writes().get("tt_trial"), Some(""));
                assert_eq!(
                    result.change.writes().get(&fill(booted, "slot_active")),
                    (vars[0].1 == "{o}").then_some(boot_vars::letter(booted))
                );
                assert_eq!(
                    result.change.history().outcome,
                    OsOutcome::FellBack {
                        os: os(1),
                        slot: boot_vars::other(booted),
                        reason: NEVER
                    }
                );
            }
        }
    }

    /// U-Boot's default environment after one boot of Slot A: what a power
    /// loss during a write of `uboot.env` leaves.
    fn reset() -> BTreeMap<String, String> {
        env(&[("bootcmd", "ab_boot"), ("slot", "a"), ("slot_a_tries", "2")])
    }

    #[test]
    fn a_reset_that_boots_the_slot_of_an_unconfirmed_update_puts_its_trial_back() {
        for before in [
            OsHistory::default().switching(os(1), Slot::A),
            OsHistory::default().on_trial(os(1), Slot::A),
            OsHistory::default().fell_back(os(1), Slot::A, RESET),
            // A give-up whose write was cut short: tried again, given up
            // again by the Confirm rule.
            OsHistory::default().fell_back(os(1), Slot::A, UNHEALTHY),
            OsHistory::default().fell_back(os(1), Slot::A, NEVER),
        ] {
            let result = after_boot(&reset(), Some(Booted::assume(Slot::A)), &before, holds);

            assert_eq!(result.boot, on_trial(Slot::A, Some(os(1))), "{before:?}");
            assert_eq!(
                result.change.writes(),
                &EnvWrites::from([
                    ("slot_active", "a"),
                    ("tt_trial", "a"),
                    ("tt_os_a", os_text(1).as_str()),
                ])
            );
            assert_eq!(
                result.change.history().outcome,
                OsOutcome::Trial {
                    os: os(1),
                    slot: Slot::A
                }
            );
            assert_eq!(
                result.change.history().failed_before(os(1).sha256),
                before.failed_before(os(1).sha256)
            );
        }
    }

    #[test]
    fn a_reset_that_boots_a_slot_flashed_since_the_update_is_no_outcome_and_no_trial() {
        // A Flash resets the boot environment, but the history on the data
        // partition still names the package the last update wrote there.
        for before in [
            OsHistory::default().switching(os(1), Slot::A),
            OsHistory::default().on_trial(os(1), Slot::A),
            OsHistory::default().fell_back(os(1), Slot::A, UNHEALTHY),
        ] {
            let mut asked = None;
            let result = after_boot(&reset(), Some(Booted::assume(Slot::A)), &before, |os| {
                asked = Some(os);
                false
            });

            assert_eq!(asked, Some(os(1)));
            assert_eq!(result.boot, kept(Slot::A));
            assert_eq!(
                result.change.writes(),
                &EnvWrites::from([("slot_active", "a"), ("slot_a_tries", "3")])
            );
            assert_eq!(result.change.history().outcome, OsOutcome::Idle);
            assert_eq!(result.change.history().failed, before.failed);
        }
    }

    #[test]
    fn only_a_lost_trial_reads_the_booted_slot_back() {
        let never = |_| panic!("read back");
        for booted in BOTH {
            // On trial, switching, or kept: the boot environment says it all.
            run_with(
                booted,
                &[("slot_active", "{b}"), ("tt_trial", "{b}")],
                &OsHistory::default().switching(os(1), booted),
                never,
            );
            run_with(
                booted,
                &[
                    ("slot_active", "{o}"),
                    ("tt_trial", "{o}"),
                    ("slot_{o}_tries", "3"),
                ],
                &OsHistory::default().switching(os(1), boot_vars::other(booted)),
                never,
            );
            run_with(
                booted,
                &[("slot_active", "{b}")],
                &OsHistory::default().confirmed(os(1), booted),
                never,
            );
            run_with(
                booted,
                &[("slot_active", "{b}")],
                &OsHistory::default().on_trial(os(1), boot_vars::other(booted)),
                never,
            );
        }
    }

    #[test]
    fn a_reset_that_boots_the_old_slot_falls_back_as_a_reset_not_a_failure() {
        for before in [
            OsHistory::default().switching(os(1), Slot::B),
            OsHistory::default().on_trial(os(1), Slot::B),
        ] {
            let result = after_boot(&reset(), Some(Booted::assume(Slot::A)), &before, holds);

            assert_eq!(result.boot, kept(Slot::A));
            assert_eq!(
                result.change.writes(),
                &EnvWrites::from([("slot_active", "a"), ("slot_a_tries", "3")])
            );
            assert_eq!(
                result.change.history().outcome,
                OsOutcome::FellBack {
                    os: os(1),
                    slot: Slot::B,
                    reason: RESET
                }
            );
            assert!(!result.change.history().failed_before(os(1).sha256));
        }
    }

    #[test]
    fn a_confirmed_update_no_longer_booted_after_a_reset_is_no_outcome() {
        let confirmed = OsHistory::default().confirmed(os(1), Slot::B);

        let result = after_boot(&reset(), Some(Booted::assume(Slot::A)), &confirmed, holds);

        assert_eq!(result.boot, kept(Slot::A));
        assert_eq!(result.change.history().outcome, OsOutcome::Idle);
        // Booted, it is simply kept.
        let result = run(Slot::B, &[("slot_active", "{b}")], &confirmed);
        assert_eq!(result.boot, kept(Slot::B));
        assert_eq!(result.change.history(), &confirmed);
    }

    #[test]
    fn a_kept_slot_is_active_with_fresh_tries_at_every_start_and_the_history_stays() {
        for booted in BOTH {
            let histories = [
                OsHistory::default(),
                OsHistory::default().confirmed(os(2), booted),
                OsHistory::default().fell_back(os(2), boot_vars::other(booted), UNHEALTHY),
            ];
            for history in histories {
                for (tries, expected) in [
                    (Some("2"), writes(booted, &[("slot_{b}_tries", "3")])),
                    (Some("0"), writes(booted, &[("slot_{b}_tries", "3")])),
                    // Unset counts as 3 for U-Boot, but is written anyway.
                    (None, writes(booted, &[("slot_{b}_tries", "3")])),
                    (Some("3"), EnvWrites::default()),
                ] {
                    let mut vars = vec![("slot_active", "{b}"), ("tt_os_{b}", "")];
                    if let Some(tries) = tries {
                        vars.push(("slot_{b}_tries", tries));
                    }

                    let result = run(booted, &vars, &history);

                    assert_eq!(result.boot, kept(booted), "{tries:?}");
                    assert_eq!(result.change.writes(), &expected, "{tries:?}");
                    assert_eq!(result.change.history(), &history, "{tries:?}");
                }
            }
        }
    }

    #[test]
    fn a_tt_trial_that_names_no_slot_is_deleted() {
        for booted in BOTH {
            let result = run(
                booted,
                &[
                    ("slot_active", "{b}"),
                    ("slot_{b}_tries", "3"),
                    ("tt_trial", "x"),
                ],
                &OsHistory::default(),
            );

            assert_eq!(result.boot, kept(booted));
            assert_eq!(result.change.writes(), &writes(booted, &[("tt_trial", "")]));
        }
    }

    /// The histories every step can leave, for the last update into either
    /// Slot.
    fn histories() -> Vec<OsHistory> {
        let mut histories = vec![OsHistory::default()];
        for slot in BOTH {
            let base = OsHistory::default();
            histories.extend([
                base.switching(os(1), slot),
                base.on_trial(os(1), slot),
                base.confirmed(os(1), slot),
                base.confirmed(os(2), slot),
                base.fell_back(os(1), slot, UNHEALTHY),
                base.fell_back(os(1), slot, NEVER),
                base.fell_back(os(1), slot, RESET),
                base.fell_back(os(2), slot, UNHEALTHY),
            ]);
        }
        histories
    }

    /// Every combination of the variables' states, booted Slot and history.
    fn every_case() -> Vec<(BTreeMap<String, String>, Option<Slot>, OsHistory)> {
        let values = |options: &[Option<&str>]| -> Vec<Option<String>> {
            options
                .iter()
                .map(|value| value.map(str::to_owned))
                .collect()
        };
        let (one, two) = (os_text(1), os_text(2));
        let trial = values(&[None, Some("a"), Some("b"), Some("x")]);
        let active = values(&[None, Some("a"), Some("b")]);
        let tries = values(&[None, Some("0"), Some("2"), Some("3")]);
        let os_names = values(&[None, Some(&one), Some(&two)]);
        let histories = histories();
        let mut cases = Vec::new();
        for trial in &trial {
            for active in &active {
                for a_tries in &tries {
                    for b_tries in &tries {
                        for os_a in &os_names {
                            for os_b in &os_names {
                                let env: BTreeMap<String, String> = [
                                    ("tt_trial", trial),
                                    ("slot_active", active),
                                    ("slot_a_tries", a_tries),
                                    ("slot_b_tries", b_tries),
                                    ("tt_os_a", os_a),
                                    ("tt_os_b", os_b),
                                ]
                                .into_iter()
                                .filter_map(|(name, value)| {
                                    value.clone().map(|value| (name.to_owned(), value))
                                })
                                .collect();
                                for booted in [None, Some(Slot::A), Some(Slot::B)] {
                                    for history in &histories {
                                        cases.push((env.clone(), booted, history.clone()));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        cases
    }

    fn applied(env: &BTreeMap<String, String>, writes: &EnvWrites) -> BTreeMap<String, String> {
        let mut env = env.clone();
        for (name, value) in writes.iter() {
            if value.is_empty() {
                env.remove(name);
            } else {
                env.insert(name.to_owned(), value.to_owned());
            }
        }
        env
    }

    #[test]
    fn every_case_covers_both_slots_variables() {
        let cases = every_case();
        for name in ["slot_b_tries", "tt_os_b", "slot_a_tries", "tt_os_a"] {
            assert!(
                cases.iter().any(|(env, _, _)| env.contains_key(name)),
                "{name}"
            );
        }
    }

    #[test]
    fn in_every_case_what_boots_next_follows_the_boot() {
        for (env, booted, history) in every_case() {
            let result = after_boot(&env, booted.map(Booted::assume), &history, holds);
            let context = format!("{env:?} booted {booted:?} {history:?}: {result:?}");
            let writes = result.change.writes();
            let next = result.change.history();

            let Some(booted) = booted else {
                assert_eq!(result.boot, Boot::Unknown, "{context}");
                assert!(writes.is_empty(), "{context}");
                assert_eq!(next, &history, "{context}");
                continue;
            };
            let other = boot_vars::other(booted);
            let after = applied(&env, writes);
            let vars = BootVars(&after);
            // Nothing ever names a package for the other Slot.
            assert_eq!(
                writes.get(&format!("tt_os_{}", boot_vars::letter(other))),
                None,
                "{context}"
            );
            match result.boot {
                Boot::Unknown => panic!("{context}"),
                Boot::Trial(trial) => {
                    assert_eq!(trial.slot.slot(), booted, "{context}");
                    assert_eq!(vars.active(), booted, "{context}");
                    assert_eq!(vars.trial(), Some(booted), "{context}");
                    if let Some(os) = trial.os {
                        assert_eq!(
                            next.outcome,
                            OsOutcome::Trial { os, slot: booted },
                            "{context}"
                        );
                    }
                }
                Boot::RebootPending(slot) => {
                    assert_eq!(slot, other, "{context}");
                    assert_eq!(vars.active(), other, "{context}");
                    assert!(vars.tries(other) > 0, "{context}");
                    assert!(vars.trial().is_some(), "{context}");
                }
                Boot::Kept(slot) => {
                    assert_eq!(slot.slot(), booted, "{context}");
                    assert_eq!(vars.active(), booted, "{context}");
                    assert_eq!(
                        after
                            .get(&format!("slot_{}_tries", boot_vars::letter(booted)))
                            .map(String::as_str),
                        Some("3"),
                        "{context}"
                    );
                    assert_eq!(vars.trial(), None, "{context}");
                    assert!(!vars.trial_is_garbage(), "{context}");
                    // Nothing an update wrote is kept unless Confirmed.
                    if next.last_in(booted).is_some() {
                        assert!(
                            matches!(next.outcome, OsOutcome::Confirmed { .. }),
                            "{context}"
                        );
                    }
                }
            }
            // The other Slot gets tries only to boot next.
            if writes
                .get(&format!("slot_{}_tries", boot_vars::letter(other)))
                .is_some()
            {
                assert_eq!(result.boot, Boot::RebootPending(other), "{context}");
            }
        }
    }

    #[test]
    fn in_every_case_deciding_again_after_the_change_changes_nothing_more() {
        for (env, booted, history) in every_case() {
            let booted = booted.map(Booted::assume);
            let first = after_boot(&env, booted, &history, holds);
            let again = after_boot(
                &applied(&env, first.change.writes()),
                booted,
                first.change.history(),
                holds,
            );

            let context = format!("{env:?} {booted:?} {history:?}");
            assert_eq!(again.boot, first.boot, "{context}");
            assert!(again.change.writes().is_empty(), "{context}");
            assert_eq!(again.change.history(), first.change.history(), "{context}");
        }
    }

    #[test]
    fn in_every_case_a_stop_between_the_history_and_the_boot_environment_decides_the_same() {
        // The history is saved first: a Device daemon stopped before the
        // boot environment's write starts again with the new history and the
        // old boot environment.
        for (env, booted, history) in every_case() {
            let booted = booted.map(Booted::assume);
            let first = after_boot(&env, booted, &history, holds);
            let again = after_boot(&env, booted, first.change.history(), holds);

            let context = format!("{env:?} {booted:?} {history:?}");
            assert_eq!(again.boot, first.boot, "{context}");
            assert_eq!(again.change.writes(), first.change.writes(), "{context}");
            assert_eq!(again.change.history(), first.change.history(), "{context}");
        }
    }
}
