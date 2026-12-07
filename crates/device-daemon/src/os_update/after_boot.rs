//! What the Device daemon makes of a boot, once at every start: from the
//! boot environment, the Slot that booted and the [`OsHistory`], whether the
//! booted Slot is on trial or kept, what to write into the boot environment
//! and what the history becomes. Pure; the runner reads and writes.
//!
//! The table ([`after_boot`]), `b` the booted Slot, `o` the other one:
//!
//! | booted  | `tt_trial` | also                               | [`Boot`]            | writes                          | history                                   |
//! |---------|------------|------------------------------------|---------------------|---------------------------------|-------------------------------------------|
//! | unknown | any        |                                    | `Unknown`           | none                            | unchanged                                 |
//! | b       | b          | `slot_active` is b                 | `Trial`             | none                            | Trial                                     |
//! | b       | b          | `slot_active` is o (a give-up)     | `RebootPending(o)`  | none                            | FellBack (its reason, else AppUnhealthy)  |
//! | b       | o          | `slot_active` is o, o has tries    | `RebootPending(o)`  | none                            | Installed                                 |
//! | b       | o          | otherwise (o ran out, or given up) | `Kept(b)`           | `slot_b_tries=3 tt_trial=`      | FellBack (its reason, else NeverConfirmed), failed |
//! | b       | none       | history in flight, `tt_os_b` is it | `Kept(b)`           | `slot_b_tries=3`                | Confirmed                                 |
//! | b       | none       | history in flight, otherwise       | `Kept(b)`           | `slot_b_tries=3`                | FellBack BootEnvReset, not failed         |
//! | b       | none       | nothing in flight                  | `Kept(b)`           | `slot_b_tries=3`                | unchanged                                 |
//!
//! "In flight": the history's outcome is Installed or Trial. A `tt_trial`
//! that names no Slot counts as none and is deleted. `slot_b_tries=3` is
//! written only when it is not 3 already. The OS of a trial is the one
//! `tt_os_<x>` names, else the one in flight; without either the history
//! stays as it is.
//!
//! The rows that look odd cover a Device daemon that stopped between two
//! steps of the runner: between the switch and the reboot (`RebootPending`
//! to the new Slot), between the give-up and the reboot (`RebootPending`
//! back), between the Confirm's write into the boot environment and the
//! history's (Confirmed).

use crate::os_update::boot_vars::{self, BootVars, EnvWrites};
use crate::os_update::history::OsHistory;
use protocol::{FallbackReason, PackageIdentity, Slot};
use std::collections::BTreeMap;

/// What a boot is, for the Device daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Boot {
    /// Which Slot booted is not known: nothing may be changed, nothing
    /// Confirmed.
    Unknown,
    /// The booted Slot is kept: no trial.
    Kept(Slot),
    /// The booted Slot is on trial: Confirm it or give it up. `os`: the
    /// package that wrote it, if known.
    Trial {
        slot: Slot,
        os: Option<PackageIdentity>,
    },
    /// The boot environment already has the next boot go to this Slot (a
    /// switch or a give-up done, the reboot not): reboot.
    RebootPending(Slot),
}

/// What [`after_boot`] decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AfterBoot {
    pub(crate) boot: Boot,
    /// To write into the boot environment, all at once.
    pub(crate) writes: EnvWrites,
    /// The history from now on.
    pub(crate) history: OsHistory,
}

/// The table in the [module docs](self).
pub(crate) fn after_boot(
    env: &BTreeMap<String, String>,
    booted: Option<Slot>,
    history: &OsHistory,
) -> AfterBoot {
    let vars = BootVars(env);
    let Some(booted) = booted else {
        return unchanged(Boot::Unknown, history);
    };
    let other = boot_vars::other(booted);
    let in_flight = history.in_flight();
    match vars.trial() {
        Some(trial) if trial == booted => {
            let os = vars.os(booted).or(in_flight);
            if vars.active() == booted {
                AfterBoot {
                    boot: Boot::Trial { slot: booted, os },
                    writes: EnvWrites::default(),
                    history: os.map_or_else(|| history.clone(), |os| history.on_trial(os)),
                }
            } else {
                let history = os.map_or_else(
                    || history.clone(),
                    |os| {
                        let reason = history
                            .fell_back_for(os)
                            .unwrap_or(FallbackReason::AppUnhealthy);
                        history.fell_back(os, reason)
                    },
                );
                AfterBoot {
                    boot: Boot::RebootPending(other),
                    writes: EnvWrites::default(),
                    history,
                }
            }
        }
        Some(_) => {
            let os = vars.os(other).or(in_flight);
            if vars.active() == other && vars.tries(other) > 0 {
                AfterBoot {
                    boot: Boot::RebootPending(other),
                    writes: EnvWrites::default(),
                    history: os.map_or_else(|| history.clone(), |os| history.installed(os)),
                }
            } else {
                let history = os.map_or_else(
                    || history.clone(),
                    |os| {
                        let reason = history
                            .fell_back_for(os)
                            .unwrap_or(FallbackReason::NeverConfirmed);
                        history.fell_back(os, reason)
                    },
                );
                AfterBoot {
                    boot: Boot::Kept(booted),
                    writes: boot_vars::and_end_trial(boot_vars::keep(vars, booted)),
                    history,
                }
            }
        }
        None => {
            let mut writes = boot_vars::keep(vars, booted);
            if vars.trial_is_garbage() {
                writes = boot_vars::and_end_trial(writes);
            }
            let history = match in_flight {
                Some(os) if vars.os(booted) == Some(os) => history.confirmed(os),
                Some(os) => history.fell_back(os, FallbackReason::BootEnvReset),
                None => history.clone(),
            };
            AfterBoot {
                boot: Boot::Kept(booted),
                writes,
                history,
            }
        }
    }
}

fn unchanged(boot: Boot, history: &OsHistory) -> AfterBoot {
    AfterBoot {
        boot,
        writes: EnvWrites::default(),
        history: history.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{OsUpdateState, Sha256Hash, SoftwareVersion};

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

    fn history(outcome: OsUpdateState) -> OsHistory {
        OsHistory {
            outcome,
            failed: Vec::new(),
        }
    }

    /// `text` with `{b}` the booted Slot and `{o}` the other one, as U-Boot
    /// names them.
    fn fill(booted: Slot, text: &str) -> String {
        let (b, o) = match booted {
            Slot::A => ("a", "b"),
            Slot::B => ("b", "a"),
        };
        text.replace("{b}", b).replace("{o}", o)
    }

    fn filled(booted: Slot, vars: &[(&str, &str)]) -> Vec<(String, String)> {
        vars.iter()
            .map(|(name, value)| (fill(booted, name), fill(booted, value)))
            .collect()
    }

    /// [`after_boot`] with `vars` ([`fill`]ed) and `booted`.
    fn run(booted: Slot, vars: &[(&str, &str)], history: &OsHistory) -> AfterBoot {
        let env = filled(booted, vars).into_iter().collect();
        after_boot(&env, Some(booted), history)
    }

    /// `vars` ([`fill`]ed) as writes.
    fn writes(booted: Slot, vars: &[(&str, &str)]) -> EnvWrites {
        filled(booted, vars)
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect()
    }

    const BOTH: [Slot; 2] = [Slot::A, Slot::B];

    fn other(slot: Slot) -> Slot {
        match slot {
            Slot::A => Slot::B,
            Slot::B => Slot::A,
        }
    }

    #[test]
    fn without_knowing_which_slot_booted_nothing_changes() {
        let trial = env(&[
            ("slot_active", "b"),
            ("tt_trial", "b"),
            ("slot_b_tries", "0"),
        ]);
        let kept = env(&[("slot_active", "a"), ("slot_a_tries", "2")]);
        let in_flight = history(OsUpdateState::Trial { os: os(1) });
        for env in [trial, kept, BTreeMap::new()] {
            assert_eq!(
                after_boot(&env, None, &in_flight),
                AfterBoot {
                    boot: Boot::Unknown,
                    writes: EnvWrites::default(),
                    history: in_flight.clone(),
                }
            );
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
                    &history(OsUpdateState::Installed { os: os(1) }),
                );

                assert_eq!(
                    result,
                    AfterBoot {
                        boot: Boot::Trial {
                            slot: booted,
                            os: Some(os(1))
                        },
                        writes: EnvWrites::default(),
                        history: history(OsUpdateState::Trial { os: os(1) }),
                    }
                );
            }
        }
    }

    #[test]
    fn a_trial_without_tt_os_takes_the_os_in_flight_or_none() {
        let vars = [
            ("slot_active", "{b}"),
            ("slot_{b}_tries", "2"),
            ("tt_trial", "{b}"),
        ];
        let installed = history(OsUpdateState::Installed { os: os(1) });

        let result = run(Slot::B, &vars, &installed);
        assert_eq!(
            result.boot,
            Boot::Trial {
                slot: Slot::B,
                os: Some(os(1))
            }
        );
        assert_eq!(result.history.outcome, OsUpdateState::Trial { os: os(1) });

        let idle = history(OsUpdateState::Idle);
        let result = run(Slot::B, &vars, &idle);
        assert_eq!(
            result.boot,
            Boot::Trial {
                slot: Slot::B,
                os: None
            }
        );
        assert_eq!(result.history, idle);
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
        let given_up = OsHistory::default().fell_back(os(1), FallbackReason::AppUnhealthy);
        for booted in BOTH {
            // The history was written first, as the runner does.
            assert_eq!(
                run(booted, &vars, &given_up),
                AfterBoot {
                    boot: Boot::RebootPending(other(booted)),
                    writes: EnvWrites::default(),
                    history: given_up.clone(),
                }
            );
            // It was not: still recorded.
            let result = run(booted, &vars, &history(OsUpdateState::Trial { os: os(1) }));
            assert_eq!(result.boot, Boot::RebootPending(other(booted)));
            assert_eq!(result.history, given_up);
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
            for before in [
                OsUpdateState::Idle,
                OsUpdateState::Confirmed { os: os(2) },
                OsUpdateState::Installed { os: os(1) },
            ] {
                assert_eq!(
                    run(booted, &vars, &history(before)),
                    AfterBoot {
                        boot: Boot::RebootPending(other(booted)),
                        writes: EnvWrites::default(),
                        history: history(OsUpdateState::Installed { os: os(1) }),
                    }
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
            let result = run(booted, &vars, &history(OsUpdateState::Trial { os: os(1) }));

            assert_eq!(result.boot, Boot::Kept(booted));
            assert_eq!(
                result.writes,
                writes(booted, &[("slot_{b}_tries", "3"), ("tt_trial", "")])
            );
            assert_eq!(
                result.history,
                OsHistory::default().fell_back(os(1), FallbackReason::NeverConfirmed)
            );
            assert!(result.history.failed_before(os(1).sha256));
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
        let given_up = OsHistory::default().fell_back(os(1), FallbackReason::AppUnhealthy);
        for booted in BOTH {
            let result = run(booted, &vars, &given_up);

            assert_eq!(result.boot, Boot::Kept(booted));
            assert_eq!(result.history, given_up);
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

                assert_eq!(result.boot, Boot::Kept(booted));
                assert_eq!(result.writes.get("tt_trial"), Some(""));
                assert_eq!(
                    result.history.outcome,
                    OsUpdateState::FellBack {
                        os: os(1),
                        reason: FallbackReason::NeverConfirmed
                    }
                );
            }
        }
    }

    #[test]
    fn a_confirm_whose_history_was_not_written_yet_is_confirmed() {
        let vars = [
            ("slot_active", "{b}"),
            ("slot_{b}_tries", "2"),
            ("tt_os_{b}", &os_text(1)),
        ];
        for booted in BOTH {
            for in_flight in [
                OsUpdateState::Trial { os: os(1) },
                OsUpdateState::Installed { os: os(1) },
            ] {
                let result = run(booted, &vars, &history(in_flight));

                assert_eq!(result.boot, Boot::Kept(booted));
                assert_eq!(result.writes, writes(booted, &[("slot_{b}_tries", "3")]));
                assert_eq!(
                    result.history,
                    history(OsUpdateState::Confirmed { os: os(1) })
                );
            }
        }
    }

    #[test]
    fn a_reset_boot_environment_during_an_update_is_its_own_reason_and_not_a_failure() {
        // U-Boot's default environment, after one boot of Slot A.
        let reset = env(&[("bootcmd", "ab_boot"), ("slot", "a"), ("slot_a_tries", "2")]);
        for in_flight in [
            OsUpdateState::Trial { os: os(1) },
            OsUpdateState::Installed { os: os(1) },
        ] {
            let result = after_boot(&reset, Some(Slot::A), &history(in_flight));

            assert_eq!(result.boot, Boot::Kept(Slot::A));
            assert_eq!(result.writes, EnvWrites::from([("slot_a_tries", "3")]));
            assert_eq!(
                result.history.outcome,
                OsUpdateState::FellBack {
                    os: os(1),
                    reason: FallbackReason::BootEnvReset
                }
            );
            assert!(!result.history.failed_before(os(1).sha256));
        }
        // Another package named on the booted Slot: the same.
        let other_os = run(
            Slot::B,
            &[("slot_active", "{b}"), ("tt_os_{b}", &os_text(2))],
            &history(OsUpdateState::Trial { os: os(1) }),
        );
        assert_eq!(
            other_os.history.outcome,
            OsUpdateState::FellBack {
                os: os(1),
                reason: FallbackReason::BootEnvReset
            }
        );
    }

    #[test]
    fn a_kept_slot_gets_fresh_tries_at_every_start_and_the_history_stays() {
        let kept = history(OsUpdateState::Confirmed { os: os(2) });
        for booted in BOTH {
            for (tries, expected) in [
                (Some("2"), writes(booted, &[("slot_{b}_tries", "3")])),
                (Some("0"), writes(booted, &[("slot_{b}_tries", "3")])),
                (None, writes(booted, &[("slot_{b}_tries", "3")])),
                (Some("3"), EnvWrites::default()),
            ] {
                let mut vars = vec![("slot_active", "{b}"), ("tt_os_{b}", "")];
                if let Some(tries) = tries {
                    vars.push(("slot_{b}_tries", tries));
                }

                assert_eq!(
                    run(booted, &vars, &kept),
                    AfterBoot {
                        boot: Boot::Kept(booted),
                        writes: expected,
                        history: kept.clone(),
                    },
                    "{tries:?}"
                );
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

            assert_eq!(result.boot, Boot::Kept(booted));
            assert_eq!(result.writes, writes(booted, &[("tt_trial", "")]));
        }
    }

    /// Every combination of the variables' states, booted Slot and history.
    fn every_case() -> Vec<(BTreeMap<String, String>, Option<Slot>, OsHistory)> {
        let values = |options: &[Option<String>]| options.to_vec();
        let trial = values(&[None, Some("a".into()), Some("b".into()), Some("x".into())]);
        let active = values(&[None, Some("a".into()), Some("b".into())]);
        let tries = values(&[None, Some("0".into()), Some("2".into()), Some("3".into())]);
        let os_names = values(&[None, Some(os_text(1)), Some(os_text(2))]);
        let histories = [
            OsUpdateState::Idle,
            OsUpdateState::Installed { os: os(1) },
            OsUpdateState::Trial { os: os(1) },
            OsUpdateState::Confirmed { os: os(2) },
            OsUpdateState::FellBack {
                os: os(1),
                reason: FallbackReason::AppUnhealthy,
            },
        ];
        let mut cases = Vec::new();
        for trial in &trial {
            for active in &active {
                for a_tries in &tries {
                    for b_tries in &tries {
                        for os_a in &os_names {
                            for os_b in &os_names {
                                let mut env = BTreeMap::new();
                                for (name, value) in [
                                    ("tt_trial", trial),
                                    ("slot_active", active),
                                    ("slot_a_tries", a_tries),
                                    ("slot_{b}_tries", b_tries),
                                    ("tt_os_a", os_a),
                                    ("tt_os_{b}", os_b),
                                ] {
                                    if let Some(value) = value {
                                        env.insert(name.to_owned(), value.clone());
                                    }
                                }
                                for booted in [None, Some(Slot::A), Some(Slot::B)] {
                                    for outcome in histories {
                                        cases.push((env.clone(), booted, history(outcome)));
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
    fn in_every_case_only_the_booted_slots_tries_and_the_trial_are_ever_written() {
        for (env, booted, history) in every_case() {
            let result = after_boot(&env, booted, &history);
            let context = format!("{env:?} booted {booted:?} {history:?}: {result:?}");

            let Some(booted) = booted else {
                assert_eq!(result.boot, Boot::Unknown, "{context}");
                assert!(result.writes.is_empty(), "{context}");
                assert_eq!(result.history, history, "{context}");
                continue;
            };
            let own_tries = format!("slot_{}_tries", boot_vars::letter(booted));
            for (name, value) in result.writes.iter() {
                assert!(
                    (name == own_tries && value == "3") || (name == "tt_trial" && value.is_empty()),
                    "{context}"
                );
            }
            match result.boot {
                Boot::Unknown => panic!("{context}"),
                Boot::Trial { slot, .. } => {
                    assert_eq!(slot, booted, "{context}");
                    assert!(result.writes.is_empty(), "{context}");
                    assert_eq!(
                        env.get("tt_trial").map(String::as_str),
                        Some(boot_vars::letter(booted))
                    );
                }
                Boot::RebootPending(slot) => {
                    assert_eq!(slot, other(booted), "{context}");
                    assert!(result.writes.is_empty(), "{context}");
                    assert_eq!(BootVars(&env).active(), slot, "{context}");
                }
                Boot::Kept(slot) => {
                    assert_eq!(slot, booted, "{context}");
                    let after = applied(&env, &result.writes);
                    assert_eq!(
                        after.get(&own_tries).map(String::as_str),
                        Some("3"),
                        "{context}"
                    );
                    assert_eq!(BootVars(&after).trial(), None, "{context}");
                }
            }
        }
    }

    #[test]
    fn in_every_case_deciding_again_after_a_restart_changes_nothing_more() {
        for (env, booted, history) in every_case() {
            let first = after_boot(&env, booted, &history);
            let again = after_boot(&applied(&env, &first.writes), booted, &first.history);

            assert_eq!(again.boot, first.boot, "{env:?} {booted:?} {history:?}");
            assert!(again.writes.is_empty(), "{env:?} {booted:?} {history:?}");
            assert_eq!(
                again.history, first.history,
                "{env:?} {booted:?} {history:?}"
            );
        }
    }
}
