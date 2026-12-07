//! The boot environment's variables that decide which Slot boots, read the
//! way the Car Thing's U-Boot reads them, and the changes an OS update makes
//! to them.
//!
//! U-Boot's `ab_boot` (ThingLabsOSS/superbird-uboot, `do_ab_boot`) reads two
//! of them at every boot:
//!
//! - `slot_active`: the Slot to boot; exactly `b` is Slot B, anything else
//!   (also none) Slot A.
//! - `slot_<x>_tries`: how many boots Slot x has left (none: 3), read as
//!   `simple_strtoul` reads it. U-Boot takes one before it boots the Slot; at
//!   0 it makes the other Slot active with 3 tries instead.
//!
//! The Device daemon adds its own, which U-Boot ignores and a Flash removes:
//!
//! - `tt_trial`: the Slot an OS update switched to and that is not Confirmed
//!   yet.
//! - `tt_os_<x>`: which TinyThing OS package wrote Slot x,
//!   `<version>:<sha256>`; none for a Slot a Flash wrote.
//!
//! An empty value deletes a variable, for U-Boot and for `fw_setenv`.

use crate::os_update::slots::{Booted, Inactive};
use protocol::{PackageIdentity, Sha256Hash, Slot, SoftwareVersion};
use std::collections::BTreeMap;

/// The tries U-Boot gives a Slot (`AB_DEFAULT_TRIES`).
pub(crate) const FRESH_TRIES: u32 = 3;

const SLOT_ACTIVE: &str = "slot_active";
const TRIAL: &str = "tt_trial";

/// Variables to set in the boot environment, all at once: a name and its new
/// value, an empty value deleting the variable.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvWrites(BTreeMap<String, String>);

impl EnvWrites {
    /// The variables in name order, with their new values (empty: delete).
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
    }

    /// No variable changes.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Writes these variables into `env` as `fw_setenv` does: an empty value
    /// deletes the variable.
    pub fn apply_to(&self, env: &mut BTreeMap<String, String>) {
        for (name, value) in self.iter() {
            if value.is_empty() {
                env.remove(name);
            } else {
                env.insert(name.to_owned(), value.to_owned());
            }
        }
    }

    fn set(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.0.insert(name.into(), value.into());
        self
    }

    /// Without the variables `vars` holds as written already (an empty
    /// value: not there).
    #[must_use]
    pub(crate) fn unless_set(mut self, vars: BootVars<'_>) -> Self {
        self.0
            .retain(|name, value| vars.0.get(name).map_or("", String::as_str) != value);
        self
    }

    /// The new value of `name`, if it is written (empty: deleted).
    #[cfg(test)]
    pub(crate) fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }
}

impl<'a> FromIterator<(&'a str, &'a str)> for EnvWrites {
    fn from_iter<I: IntoIterator<Item = (&'a str, &'a str)>>(vars: I) -> Self {
        vars.into_iter()
            .fold(Self::default(), |writes, (name, value)| {
                writes.set(name, value)
            })
    }
}

impl<const N: usize> From<[(&str, &str); N]> for EnvWrites {
    fn from(vars: [(&str, &str); N]) -> Self {
        vars.into_iter().collect()
    }
}

/// The boot environment as it was read.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BootVars<'a>(pub(crate) &'a BTreeMap<String, String>);

impl BootVars<'_> {
    fn get(&self, name: &str) -> Option<&str> {
        // An empty value is no value (U-Boot drops it when it loads).
        self.0
            .get(name)
            .map(String::as_str)
            .filter(|value| !value.is_empty())
    }

    /// The Slot U-Boot boots next, unless it is out of tries.
    pub(crate) fn active(&self) -> Slot {
        match self.get(SLOT_ACTIVE) {
            Some("b") => Slot::B,
            _ => Slot::A,
        }
    }

    /// The boots `slot` has left, as U-Boot counts them: 0 or less means it
    /// is out of tries.
    pub(crate) fn tries(&self, slot: Slot) -> i64 {
        match self.get(&tries_var(slot)) {
            #[expect(clippy::cast_possible_wrap, reason = "U-Boot's (long) cast of a ulong")]
            Some(text) => simple_strtoul_base10(text) as i64,
            None => i64::from(FRESH_TRIES),
        }
    }

    /// The Slot on trial (`tt_trial`); `None` without one, also for a value
    /// that names no Slot.
    pub(crate) fn trial(&self) -> Option<Slot> {
        self.get(TRIAL).and_then(parse_slot)
    }

    /// `tt_trial` is set to something that names no Slot.
    #[cfg(test)]
    pub(crate) fn trial_is_garbage(&self) -> bool {
        self.get(TRIAL).is_some() && self.trial().is_none()
    }

    /// The TinyThing OS package that wrote `slot` (`tt_os_<x>`); `None`
    /// without one or for a value that is not `<version>:<sha256>`.
    pub(crate) fn os(&self, slot: Slot) -> Option<PackageIdentity> {
        self.get(&os_var(slot)).and_then(parse_identity)
    }
}

/// Switch to `slot`, just written with `os`: it boots next, on trial, with
/// fresh tries.
pub(crate) fn switch_to(slot: Inactive, os: PackageIdentity) -> EnvWrites {
    let slot = slot.slot();
    EnvWrites::default()
        .set(SLOT_ACTIVE, letter(slot))
        .set(tries_var(slot), FRESH_TRIES.to_string())
        .set(TRIAL, letter(slot))
        .set(os_var(slot), identity(os))
}

/// Confirm `slot` (on trial): kept, with fresh tries.
pub(crate) fn confirm(slot: Booted) -> EnvWrites {
    EnvWrites::default()
        .set(tries_var(slot.slot()), FRESH_TRIES.to_string())
        .set(TRIAL, "")
}

/// Give up `slot` (on trial): the other Slot boots next, with fresh tries,
/// and `slot` has none left. `tt_trial` stays, so the next boot sees a
/// trial that ended without a Confirm.
pub(crate) fn give_up(slot: Booted) -> EnvWrites {
    let old = other(slot.slot());
    EnvWrites::default()
        .set(SLOT_ACTIVE, letter(old))
        .set(tries_var(old), FRESH_TRIES.to_string())
        .set(tries_var(slot.slot()), "0")
}

/// Put `slot` on trial again with `os`, which wrote it: after a reset boot
/// environment lost the trial of the Slot that booted.
pub(crate) fn trial_back(slot: Booted, os: PackageIdentity) -> EnvWrites {
    let slot = slot.slot();
    EnvWrites::default()
        .set(SLOT_ACTIVE, letter(slot))
        .set(TRIAL, letter(slot))
        .set(os_var(slot), identity(os))
}

/// Before an OS update writes into `slot`: the booted Slot is the one
/// U-Boot boots, and `slot` no longer names a package.
pub(crate) fn before_writing(slot: Inactive) -> EnvWrites {
    EnvWrites::default()
        .set(SLOT_ACTIVE, letter(other(slot.slot())))
        .set(os_var(slot.slot()), "")
}

/// Keep `slot` (not on trial): it boots next, with fresh tries, as long as
/// it keeps booting.
pub(crate) fn keep(slot: Booted) -> EnvWrites {
    EnvWrites::default()
        .set(SLOT_ACTIVE, letter(slot.slot()))
        .set(tries_var(slot.slot()), FRESH_TRIES.to_string())
}

/// `writes` and then `tt_trial` deleted.
pub(crate) fn and_end_trial(writes: EnvWrites) -> EnvWrites {
    writes.set(TRIAL, "")
}

pub(crate) fn other(slot: Slot) -> Slot {
    match slot {
        Slot::A => Slot::B,
        Slot::B => Slot::A,
    }
}

/// A Slot as U-Boot names it.
pub(crate) fn letter(slot: Slot) -> &'static str {
    match slot {
        Slot::A => "a",
        Slot::B => "b",
    }
}

pub(crate) fn parse_slot(text: &str) -> Option<Slot> {
    match text {
        "a" => Some(Slot::A),
        "b" => Some(Slot::B),
        _ => None,
    }
}

fn tries_var(slot: Slot) -> String {
    format!("slot_{}_tries", letter(slot))
}

fn os_var(slot: Slot) -> String {
    format!("tt_os_{}", letter(slot))
}

/// `<version>:<sha256>`.
fn identity(os: PackageIdentity) -> String {
    format!("{}:{}", os.version, os.sha256)
}

fn parse_identity(text: &str) -> Option<PackageIdentity> {
    let (version, hash) = text.split_once(':')?;
    let version: SoftwareVersion = version.parse().ok()?;
    if hash.len() != 64 {
        return None;
    }
    let mut sha256 = [0; 32];
    for (byte, pair) in sha256.iter_mut().zip(hash.as_bytes().chunks(2)) {
        let digit = |ch: u8| match ch {
            b'0'..=b'9' => Some(ch - b'0'),
            b'a'..=b'f' => Some(ch - b'a' + 10),
            _ => None,
        };
        *byte = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Some(PackageIdentity {
        version,
        sha256: Sha256Hash(sha256),
    })
}

/// U-Boot's `simple_strtoul(text, NULL, 10)`: a `0x` prefix still makes it
/// hex; it stops at the first character that is no digit; a 64-bit `ulong`
/// that wraps.
fn simple_strtoul_base10(text: &str) -> u64 {
    let bytes = text.as_bytes();
    let (digits, base) = match bytes {
        [b'0', x, rest @ ..] if x.eq_ignore_ascii_case(&b'x') => (rest, 16),
        _ => (bytes, 10),
    };
    let mut result: u64 = 0;
    for &ch in digits {
        let Some(value) = char::from(ch).to_digit(base) else {
            break;
        };
        result = result
            .wrapping_mul(u64::from(base))
            .wrapping_add(u64::from(value));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const OS: PackageIdentity = PackageIdentity {
        version: SoftwareVersion::new(0, 2, 0),
        sha256: Sha256Hash([0xab; 32]),
    };
    const OS_TEXT: &str = "0.2.0:abababababababababababababababababababababababababababababababab";

    fn env(vars: &[(&str, &str)]) -> BTreeMap<String, String> {
        vars.iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn a_switch_makes_the_new_slot_active_on_trial_with_fresh_tries_and_names_its_os() {
        assert_eq!(
            switch_to(Booted::assume(Slot::A).inactive(), OS),
            EnvWrites::from([
                ("slot_active", "b"),
                ("slot_b_tries", "3"),
                ("tt_trial", "b"),
                ("tt_os_b", OS_TEXT),
            ])
        );
    }

    #[test]
    fn a_confirm_gives_fresh_tries_and_ends_the_trial() {
        assert_eq!(
            confirm(Booted::assume(Slot::A)),
            EnvWrites::from([("slot_a_tries", "3"), ("tt_trial", "")])
        );
    }

    #[test]
    fn giving_up_makes_the_old_slot_active_and_leaves_the_trial_slot_no_tries() {
        assert_eq!(
            give_up(Booted::assume(Slot::B)),
            EnvWrites::from([
                ("slot_active", "a"),
                ("slot_a_tries", "3"),
                ("slot_b_tries", "0"),
            ])
        );
    }

    #[test]
    fn before_writing_a_slot_the_other_one_is_active_and_the_slot_names_no_os() {
        assert_eq!(
            before_writing(Booted::assume(Slot::B).inactive()),
            EnvWrites::from([("slot_active", "b"), ("tt_os_a", "")])
        );
    }

    #[test]
    fn keeping_a_slot_makes_it_active_with_fresh_tries() {
        assert_eq!(
            keep(Booted::assume(Slot::B)),
            EnvWrites::from([("slot_active", "b"), ("slot_b_tries", "3")])
        );
    }

    #[test]
    fn putting_a_trial_back_names_the_slot_active_on_trial_with_its_os() {
        assert_eq!(
            trial_back(Booted::assume(Slot::A), OS),
            EnvWrites::from([
                ("slot_active", "a"),
                ("tt_trial", "a"),
                ("tt_os_a", OS_TEXT),
            ])
        );
    }

    #[test]
    fn writes_already_in_the_environment_are_dropped() {
        let vars = env(&[
            ("slot_b_tries", "3"),
            ("slot_active", "a"),
            ("tt_trial", ""),
        ]);
        let writes = EnvWrites::from([
            ("slot_b_tries", "3"),
            ("slot_active", "b"),
            ("tt_trial", ""),
            ("tt_os_b", ""),
            ("slot_a_tries", "3"),
        ]);

        assert_eq!(
            writes.unless_set(BootVars(&vars)),
            EnvWrites::from([("slot_active", "b"), ("slot_a_tries", "3")])
        );
    }

    #[test]
    fn the_os_a_switch_names_reads_back() {
        let writes = switch_to(Booted::assume(Slot::B).inactive(), OS);
        let env = env(&writes.iter().collect::<Vec<_>>());

        assert_eq!(BootVars(&env).os(Slot::A), Some(OS));
        assert_eq!(BootVars(&env).trial(), Some(Slot::A));
        assert_eq!(BootVars(&env).active(), Slot::A);
        assert_eq!(BootVars(&env).tries(Slot::A), 3);
    }

    #[test]
    fn an_os_value_that_is_not_version_colon_hash_names_none() {
        let bad = [
            "",
            "0.2.0",
            OS_TEXT.replace(':', " ").as_str(),
            &OS_TEXT[..OS_TEXT.len() - 1],
            &format!("{OS_TEXT}0"),
            &OS_TEXT.to_uppercase(),
            &OS_TEXT.replace("0.2.0", "0.2"),
            &OS_TEXT.replacen('a', "g", 1),
        ]
        .map(str::to_owned);
        for text in bad {
            assert_eq!(
                BootVars(&env(&[("tt_os_b", &text)])).os(Slot::B),
                None,
                "{text:?}"
            );
        }
    }

    #[test]
    fn the_active_slot_is_b_only_for_exactly_b() {
        assert_eq!(BootVars(&env(&[("slot_active", "b")])).active(), Slot::B);
        for active in ["a", "B", "bb", " b", ""] {
            assert_eq!(
                BootVars(&env(&[("slot_active", active)])).active(),
                Slot::A,
                "{active:?}"
            );
        }
        assert_eq!(BootVars(&env(&[])).active(), Slot::A);
    }

    #[test]
    fn tries_read_as_u_boot_reads_them() {
        let table: &[(&str, i64)] = &[
            ("3", 3),
            ("0", 0),
            ("", 3),
            ("02", 2),
            ("0x10", 16),
            ("0X2", 2),
            ("2x", 2),
            ("3a", 3),
            ("x", 0),
            ("-1", 0),
            (" 3", 0),
            ("18446744073709551615", -1),
            ("9223372036854775808", i64::MIN),
            ("18446744073709551617", 1),
        ];
        for (text, tries) in table {
            assert_eq!(
                BootVars(&env(&[("slot_a_tries", text)])).tries(Slot::A),
                *tries,
                "{text:?}"
            );
        }
        assert_eq!(BootVars(&env(&[])).tries(Slot::A), 3);
    }

    #[test]
    fn a_trial_names_a_slot_only_as_a_or_b() {
        assert_eq!(BootVars(&env(&[("tt_trial", "b")])).trial(), Some(Slot::B));
        let garbage = env(&[("tt_trial", "B")]);
        assert_eq!(BootVars(&garbage).trial(), None);
        assert!(BootVars(&garbage).trial_is_garbage());
        assert!(!BootVars(&env(&[("tt_trial", "")])).trial_is_garbage());
    }
}
