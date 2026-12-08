//! The trial guard (`tinything-trial-guard`, ticket 14): the shell script the
//! Device runs 10 minutes after boot, here under `sh` with a fake kernel
//! command line, a fake `fw_printenv` over a boot environment file and a fake
//! reboot that leaves a marker. It reboots only a Slot still on trial, and a
//! boot environment it cannot read fails the run instead of passing as "no
//! trial".
//!
//! It needs a POSIX `sh` on the PATH (Linux, or Windows with Git for
//! Windows); without one every test says so and passes.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use test_support::TempFolder;

const BOOTED_A: &str = "root=PARTLABEL=root_a ro rootwait superbird.slot=a panic=10";

/// A boot environment as on a Device that runs Slot A after an OS update.
const ENV_TRIAL_A: &str = "slot_active=a\nslot_a_tries=2\nslot_b_tries=3\ntt_trial=a\n";

fn guard_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../os/meta-tinything/recipes-tinything/tinything-trial-guard/files/tinything-trial-guard")
}

fn sh_available() -> bool {
    let found = Command::new("sh")
        .args(["-c", "true"])
        .output()
        .is_ok_and(|output| output.status.success());
    if !found {
        eprintln!("skipped: no POSIX sh on the PATH to run the trial guard script");
    }
    found
}

/// A path `sh` reads the same on Linux and on Windows (Git for Windows takes
/// `C:/...`).
fn for_sh(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn write_script(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// One run of the guard.
struct Run {
    output: Output,
    rebooted: bool,
    kernel_log: String,
}

impl Run {
    fn stdout(&self) -> String {
        String::from_utf8_lossy(&self.output.stdout).into_owned()
    }
    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.output.stderr).into_owned()
    }
}

/// Runs the guard with `cmdline` as `/proc/cmdline` and `env` as the boot
/// environment (`None`: the environment cannot be read).
fn run_guard(cmdline: &str, env: Option<&str>) -> Run {
    let folder = TempFolder::new("trial-guard");
    let dir = folder.path();
    std::fs::write(dir.join("cmdline"), format!("{cmdline}\n")).unwrap();
    let env_file = dir.join("uboot.env");
    if let Some(env) = env {
        std::fs::write(&env_file, env).unwrap();
    }
    // Like libubootenv's fw_printenv -n: the value, or an error and a
    // non-zero exit for a name that is not set or an environment it cannot
    // read (243 on the Device for a damaged one).
    write_script(
        &dir.join("fw_printenv"),
        &format!(
            r###"#!/bin/sh
[ "$1" = -n ] || exit 2
if [ ! -r '{env}' ]; then echo "Cannot read environment, using default" >&2; exit 243; fi
line=$(grep "^$2=" '{env}') || {{ echo "## Error: \"$2\" not defined" >&2; exit 1; }}
printf '%s\n' "${{line#*=}}"
"###,
            env = for_sh(&env_file)
        ),
    );
    let marker = dir.join("rebooted");
    write_script(
        &dir.join("reboot"),
        &format!("#!/bin/sh\necho \"$@\" > '{}'\n", for_sh(&marker)),
    );
    let kmsg = dir.join("kmsg");
    let output = Command::new("sh")
        .arg(for_sh(&guard_script()))
        .env("TT_CMDLINE", for_sh(&dir.join("cmdline")))
        .env("TT_FW_PRINTENV", for_sh(&dir.join("fw_printenv")))
        .env("TT_REBOOT", for_sh(&dir.join("reboot")))
        .env("TT_KMSG", for_sh(&kmsg))
        .output()
        .unwrap();
    Run {
        output,
        rebooted: marker.exists(),
        kernel_log: std::fs::read_to_string(&kmsg).unwrap_or_default(),
    }
}

#[test]
fn a_trial_of_the_booted_slot_is_rebooted() {
    if !sh_available() {
        return;
    }
    let run = run_guard(BOOTED_A, Some(ENV_TRIAL_A));
    assert!(run.rebooted, "no reboot: {} {}", run.stdout(), run.stderr());
    assert!(run.output.status.success());
    assert!(
        run.kernel_log.contains("Slot a is still on trial"),
        "{}",
        run.kernel_log
    );
}

#[test]
fn a_trial_of_the_other_slot_is_left_alone() {
    if !sh_available() {
        return;
    }
    let run = run_guard(
        "root=PARTLABEL=root_b ro superbird.slot=b panic=10",
        Some(ENV_TRIAL_A),
    );
    assert!(!run.rebooted);
    assert!(run.output.status.success(), "{}", run.stderr());
}

#[test]
fn no_trial_is_left_alone() {
    if !sh_available() {
        return;
    }
    let run = run_guard(BOOTED_A, Some("slot_active=a\nslot_a_tries=3\n"));
    assert!(!run.rebooted);
    assert!(run.output.status.success(), "{}", run.stderr());
}

#[test]
fn a_confirmed_trial_is_left_alone() {
    if !sh_available() {
        return;
    }
    let run = run_guard(BOOTED_A, Some("slot_active=a\ntt_trial=\n"));
    assert!(!run.rebooted);
    assert!(run.output.status.success(), "{}", run.stderr());
}

#[test]
fn an_unreadable_boot_environment_fails_without_a_reboot() {
    if !sh_available() {
        return;
    }
    let run = run_guard(BOOTED_A, None);
    assert!(!run.rebooted);
    assert!(!run.output.status.success());
    // The reason reaches the journal: fw_printenv's own error.
    assert!(
        run.stderr().contains("Cannot read environment"),
        "{}",
        run.stderr()
    );
}

#[test]
fn a_command_line_without_a_slot_is_left_alone() {
    if !sh_available() {
        return;
    }
    let run = run_guard("root=/dev/mmcblk0p2 ro rootwait", Some(ENV_TRIAL_A));
    assert!(!run.rebooted);
    assert!(run.output.status.success(), "{}", run.stderr());
}
