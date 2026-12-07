//! What the Car Thing's U-Boot does with its environment at power-on, ported
//! line by line from its C source, so a [`FakeBoot`](super::FakeBoot) boots
//! the Slot the real Device would.
//!
//! The source: ThingLabsOSS/superbird-uboot at 89aaad01944b (the revision
//! meta-superbird's `superbird-uboot_git.bb` pins):
//!
//! - `board/amlogic/spotify-carthing/spotify-carthing.c`: `resolve_slot`,
//!   the `slot` publish in `misc_init_r` and `do_ab_boot`, the `bootcmd`;
//! - `env/common.c`: `env_get_ulong`;
//! - `lib/strto.c`: `simple_strtoul` with `_parse_integer_fixup_radix` and
//!   `decode_digit`;
//! - `lib/hashtable.c`: `himport_r`, which drops a saved `name=` (an empty
//!   value) on import;
//! - `include/configs/spotify-carthing.h`: the compiled-in default
//!   environment, used when the saved one is missing or damaged; it names no
//!   Slot.
//!
//! What it leaves out: everything that does not touch the Slot variables
//! (the serial number, the charger cap, the boot route), and a failing
//! `env_save`, which U-Boot only warns about.

use protocol::Slot;
use std::collections::BTreeMap;

/// A U-Boot environment: variable names and their values.
pub(crate) type Env = BTreeMap<String, String>;

/// `AB_DEFAULT_TRIES`.
const AB_DEFAULT_TRIES: u64 = 3;

/// One run of `do_ab_boot`.
#[derive(Debug, PartialEq, Eq)]
enum Run {
    /// `sysboot` of this Slot (with the extlinux `superbird.slot=` it sets).
    Booted(Slot),
    /// `run_command("reset", 0)`: power-on again.
    Reset,
}

/// Powers the Device on: U-Boot loads `saved` (the default environment when
/// it is `None`: missing or damaged), publishes `slot`, runs `ab_boot` and
/// starts again after a `reset`, until a Slot boots. `saved` is what U-Boot
/// left in `uboot.env`.
pub(crate) fn power_on(saved: &mut Option<Env>) -> Slot {
    // ab_boot resets at most once: the failover gives the other Slot fresh
    // tries, which boot.
    for _ in 0..2 {
        let mut env = env_load(saved.as_ref());
        misc_init_r_publish_slot(&mut env);
        if let Run::Booted(slot) = do_ab_boot(&mut env, saved) {
            return slot;
        }
    }
    unreachable!("ab_boot reset twice in a row");
}

/// `env_load`, then `himport_r`: a saved `name=` deletes `name`.
fn env_load(saved: Option<&Env>) -> Env {
    match saved {
        Some(saved) => saved
            .iter()
            .filter(|(_, value)| !value.is_empty())
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect(),
        None => default_env(),
    }
}

/// The compiled-in default environment's part that matters here: `bootcmd`
/// is `ab_boot`; no Slot variable.
pub(crate) fn default_env() -> Env {
    Env::from([("bootcmd".to_owned(), "ab_boot".to_owned())])
}

/// From `misc_init_r`:
///
/// ```c
/// if (!env_get("slot")) {
///     slot_str[0] = resolve_slot();
///     slot_str[1] = '\0';
///     env_set("slot", slot_str);
/// }
/// ```
fn misc_init_r_publish_slot(env: &mut Env) {
    if env_get(env, "slot").is_none() {
        env_set(env, "slot", letter(resolve_slot(env)));
    }
}

/// ```c
/// const char *active = env_get("slot_active");
/// return (active && active[0] == 'b' && active[1] == '\0') ? 'b' : 'a';
/// ```
fn resolve_slot(env: &Env) -> Slot {
    match env_get(env, "slot_active") {
        Some("b") => Slot::B,
        _ => Slot::A,
    }
}

/// `do_ab_boot`; `saved` is `uboot.env`, written by `env_save`.
fn do_ab_boot(env: &mut Env, saved: &mut Option<Env>) -> Run {
    // slot = resolve_slot();
    // other = (slot == 'a') ? 'b' : 'a';
    let slot = resolve_slot(env);
    let other = match slot {
        Slot::A => Slot::B,
        Slot::B => Slot::A,
    };

    // snprintf(tries_var, sizeof(tries_var), "slot_%c_tries", slot);
    // tries = (long)env_get_ulong(tries_var, 10, AB_DEFAULT_TRIES);
    let tries_var = format!("slot_{}_tries", letter(slot));
    #[expect(clippy::cast_possible_wrap, reason = "C's (long) cast of a ulong")]
    let tries = env_get_ulong(env, &tries_var, 10, AB_DEFAULT_TRIES) as i64;

    if tries <= 0 {
        // slot_str[0] = other; env_set("slot_active", slot_str);
        env_set(env, "slot_active", letter(other));
        // snprintf(tries_var, ..., "slot_%c_tries", other);
        // env_set_ulong(tries_var, AB_DEFAULT_TRIES);
        let tries_var = format!("slot_{}_tries", letter(other));
        env_set_ulong(env, &tries_var, AB_DEFAULT_TRIES);
        // if (env_save()) printf(...);
        env_save(env, saved);
        // run_command("reset", 0);
        return Run::Reset;
    }

    // env_set_ulong(tries_var, tries - 1);
    #[expect(clippy::cast_sign_loss, reason = "C's conversion to ulong; tries > 0")]
    env_set_ulong(env, &tries_var, (tries - 1) as u64);
    // if (env_save()) printf(...);
    env_save(env, saved);

    // slot_str[0] = slot; env_set("slot", slot_str);
    env_set(env, "slot", letter(slot));

    // run_command("part number mmc 0 boot_%c ... sysboot ...", 0);
    // (sysboot only returns when the boot failed; a FakeBoot's never does.)
    Run::Booted(slot)
}

fn env_get<'a>(env: &'a Env, name: &str) -> Option<&'a str> {
    env.get(name).map(String::as_str)
}

/// `env_set`: an empty value deletes the variable.
fn env_set(env: &mut Env, name: &str, value: &str) {
    if value.is_empty() {
        env.remove(name);
    } else {
        env.insert(name.to_owned(), value.to_owned());
    }
}

/// `env_set_ulong`: `"%lu"`.
fn env_set_ulong(env: &mut Env, name: &str, value: u64) {
    env_set(env, name, &value.to_string());
}

/// ```c
/// const char *str = env_get(name);
/// return str ? simple_strtoul(str, NULL, base) : default_val;
/// ```
fn env_get_ulong(env: &Env, name: &str, base: u32, default_val: u64) -> u64 {
    match env_get(env, name) {
        Some(text) => simple_strtoul(text.as_bytes(), base),
        None => default_val,
    }
}

/// `simple_strtoul` (a 64-bit `ulong`, wrapping as C's unsigned arithmetic
/// does).
fn simple_strtoul(text: &[u8], base: u32) -> u64 {
    let (mut rest, base) = parse_integer_fixup_radix(text, base);
    let mut result: u64 = 0;
    // while (value = decode_digit(*cp), value < base) {
    while let Some(&ch) = rest.first() {
        let value = decode_digit(ch);
        if value >= base {
            break;
        }
        // result = result * base + value;
        result = result
            .wrapping_mul(u64::from(base))
            .wrapping_add(u64::from(value));
        rest = &rest[1..];
    }
    result
}

/// `_parse_integer_fixup_radix`: a `0x` (or `0X`) prefix makes it hex, even
/// with a base given; a leading `0` makes it octal only without one.
fn parse_integer_fixup_radix(text: &[u8], mut base: u32) -> (&[u8], u32) {
    let mut rest = text;
    if text.first() == Some(&b'0') {
        let ch = text.get(1).copied().unwrap_or(0).to_ascii_lowercase();
        if ch == b'x' {
            base = 16;
            rest = &text[2..];
        } else if base == 0 {
            base = 8;
        }
    }
    if base == 0 {
        base = 10;
    }
    (rest, base)
}

/// `decode_digit`: a hex digit's value, 256 for anything else.
fn decode_digit(ch: u8) -> u32 {
    if !ch.is_ascii_hexdigit() {
        return 256;
    }
    let ch = ch.to_ascii_lowercase();
    if ch <= b'9' {
        u32::from(ch - b'0')
    } else {
        u32::from(ch - b'a') + 0xa
    }
}

/// `env_save`: `uboot.env` becomes the environment in memory.
fn env_save(env: &Env, saved: &mut Option<Env>) {
    *saved = Some(env.clone());
}

/// A Slot as U-Boot writes it.
pub(crate) fn letter(slot: Slot) -> &'static str {
    match slot {
        Slot::A => "a",
        Slot::B => "b",
    }
}

#[cfg(test)]
mod tests {
    //! Expected values read off the C source by hand, not computed the way
    //! the port computes them.

    use super::*;

    fn env(vars: &[(&str, &str)]) -> Env {
        vars.iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    /// Powers on with `vars` saved; the Slot booted and the saved
    /// environment after.
    fn boot(vars: &[(&str, &str)]) -> (Slot, Env) {
        let mut saved = Some(env(vars));
        let slot = power_on(&mut saved);
        (slot, saved.unwrap())
    }

    #[test]
    fn without_a_saved_environment_slot_a_boots_and_the_default_is_saved_with_a_try_burnt() {
        let mut saved = None;

        assert_eq!(power_on(&mut saved), Slot::A);
        assert_eq!(
            saved,
            Some(env(&[
                ("bootcmd", "ab_boot"),
                ("slot", "a"),
                ("slot_a_tries", "2"),
            ]))
        );
    }

    #[test]
    fn the_active_slot_boots_and_one_try_is_burnt_before_it_boots() {
        let (slot, saved) = boot(&[("slot_active", "b"), ("slot_b_tries", "3"), ("slot", "b")]);

        assert_eq!(slot, Slot::B);
        assert_eq!(
            saved,
            env(&[("slot", "b"), ("slot_active", "b"), ("slot_b_tries", "2")])
        );
    }

    #[test]
    fn an_unset_or_empty_counter_counts_as_three() {
        for vars in [
            &[("slot_active", "b")][..],
            &[("slot_active", "b"), ("slot_b_tries", "")],
        ] {
            let (slot, saved) = boot(vars);

            assert_eq!(slot, Slot::B);
            assert_eq!(saved.get("slot_b_tries").unwrap(), "2");
        }
    }

    #[test]
    fn only_exactly_b_names_slot_b() {
        for active in ["a", "B", "bb", " b", "b ", "c", "1", ""] {
            let (slot, _) = boot(&[("slot_active", active)]);

            assert_eq!(slot, Slot::A, "slot_active={active:?}");
        }
    }

    #[test]
    fn the_last_try_still_boots_and_leaves_zero() {
        let (slot, saved) = boot(&[("slot_active", "b"), ("slot_b_tries", "1")]);

        assert_eq!(slot, Slot::B);
        assert_eq!(saved.get("slot_b_tries").unwrap(), "0");
    }

    #[test]
    fn an_exhausted_slot_fails_over_to_the_other_with_fresh_tries() {
        let (slot, saved) = boot(&[
            ("slot_active", "b"),
            ("slot_b_tries", "0"),
            ("slot_a_tries", "0"),
            ("slot", "b"),
        ]);

        assert_eq!(slot, Slot::A);
        // Failover: slot_active=a, slot_a_tries=3, saved; reset; then one
        // try burnt. The exhausted Slot keeps its 0; the `slot` saved is the
        // one from before (it is set only after the save).
        assert_eq!(
            saved,
            env(&[
                ("slot", "b"),
                ("slot_a_tries", "2"),
                ("slot_active", "a"),
                ("slot_b_tries", "0"),
            ])
        );
    }

    #[test]
    fn a_stale_slot_variable_is_saved_as_it_was() {
        let (slot, saved) = boot(&[("slot_active", "b"), ("slot", "a")]);

        assert_eq!(slot, Slot::B);
        assert_eq!(saved.get("slot").unwrap(), "a");
    }

    #[test]
    fn counters_read_as_simple_strtoul_reads_them() {
        // (value, Some(tries saved after booting Slot B) or None: B is
        // exhausted and Slot A boots).
        let table: &[(&str, Option<&str>)] = &[
            ("2", Some("1")),
            ("02", Some("1")),
            ("0x2", Some("1")),
            ("0X2", Some("1")),
            ("2x", Some("1")),
            ("3a", Some("2")),
            ("10", Some("9")),
            ("x", None),
            ("0x", None),
            ("0xg", None),
            ("-1", None),
            (" 3", None),
            ("+3", None),
            // ulong max: (long) -1.
            ("18446744073709551615", None),
            // The largest long still boots; one more is negative.
            ("9223372036854775807", Some("9223372036854775806")),
            ("9223372036854775808", None),
            // 2^64 + 1 wraps to 1.
            ("18446744073709551617", Some("0")),
        ];
        for (value, after) in table {
            let (slot, saved) = boot(&[("slot_active", "b"), ("slot_b_tries", value)]);

            match after {
                Some(after) => {
                    assert_eq!(slot, Slot::B, "slot_b_tries={value:?}");
                    assert_eq!(saved.get("slot_b_tries").unwrap(), after);
                }
                None => {
                    assert_eq!(slot, Slot::A, "slot_b_tries={value:?}");
                    assert_eq!(saved.get("slot_active").unwrap(), "a");
                }
            }
        }
    }

    #[test]
    fn two_slots_that_never_reset_their_tries_take_turns_three_boots_each() {
        let mut saved = None;
        let boots: Vec<Slot> = (0..9).map(|_| power_on(&mut saved)).collect();

        use Slot::{A, B};
        assert_eq!(boots, [A, A, A, B, B, B, A, A, A]);
    }
}
