//! The boot environment: U-Boot's variables in `uboot.env` on the env
//! partition, which decide the Slot that boots ([`boot_vars`](super::boot_vars)).
//! [`BootEnv`] reads and writes it; on the Device [`FwEnv`] does, with
//! libubootenv's `fw_printenv` and `fw_setenv`.

use crate::os_update::boot_vars::EnvWrites;
use crate::subprocess::run_at_most;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// The boot environment.
///
/// Both calls block, on the Device for as long as a `fw_*` tool runs (at
/// most [`FW_TIMEOUT`] each): the runner calls them off the Device daemon's
/// thread (`spawn_blocking`). The Device daemon runs on one thread and must
/// tell systemd every 5 seconds that it is alive (the Watchdog stops it after
/// 10 seconds of silence).
pub trait BootEnv: Send + Sync + std::fmt::Debug {
    /// Every variable and its value. Fails while the boot environment is
    /// damaged (on the Device there is no default for Linux to fall back on).
    fn read(&self) -> io::Result<BTreeMap<String, String>>;

    /// Sets every variable of `writes` (an empty value deletes it) in one
    /// write of the boot environment. After a failure the variables may be
    /// as before or as written; a power loss during the write can instead
    /// leave the boot environment damaged (one `uboot.env` without a
    /// redundant copy, rewritten in place), so that U-Boot boots its default
    /// environment: Slot A, none of the Device daemon's variables. The steps
    /// are made for that ([`steps`](super::steps)).
    fn write(&self, writes: &EnvWrites) -> io::Result<()>;
}

/// How long a `fw_printenv` or `fw_setenv` may take before it is killed and
/// counts as failed: it reads or writes one small file, so only a stuck
/// storage takes longer.
pub const FW_TIMEOUT: Duration = Duration::from_secs(10);

/// The longest `name=value` line a `fw_setenv` script may hold: libubootenv
/// reads it with `fgets` into 2048 bytes and would split a longer one.
const MAX_LINE: usize = 2000;

/// The boot environment through libubootenv's tools: `fw_printenv` lists it,
/// `fw_setenv -s -` writes a script of `name=value` lines in one go (one
/// `uboot.env` written with its CRC).
///
/// libubootenv's `fw_setenv` ignores a script line it cannot apply and still
/// writes (exit status 0), so [`write`](BootEnv::write) reads the
/// environment back and fails unless every variable is as written.
#[derive(Debug, Clone)]
pub struct FwEnv {
    printenv: PathBuf,
    setenv: PathBuf,
    config: Option<PathBuf>,
    timeout: Duration,
}

impl Default for FwEnv {
    fn default() -> Self {
        Self::new()
    }
}

impl FwEnv {
    /// The Device's: `/usr/bin/fw_printenv` and `/usr/bin/fw_setenv` with
    /// their default configuration (`/etc/fw_env.config`).
    pub fn new() -> Self {
        Self::with_programs("/usr/bin/fw_printenv", "/usr/bin/fw_setenv", None)
    }

    /// The tools at `printenv` and `setenv`, given `-c config` when `config`
    /// is set.
    pub fn with_programs(
        printenv: impl Into<PathBuf>,
        setenv: impl Into<PathBuf>,
        config: Option<PathBuf>,
    ) -> Self {
        Self {
            printenv: printenv.into(),
            setenv: setenv.into(),
            config,
            timeout: FW_TIMEOUT,
        }
    }

    /// The same tools, killed after `timeout` instead of [`FW_TIMEOUT`].
    #[cfg(all(test, target_os = "linux"))]
    fn with_timeout(self, timeout: Duration) -> Self {
        Self { timeout, ..self }
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        if let Some(config) = &self.config {
            command.arg("-c").arg(config);
        }
        command
    }

    fn printenv_command(&self) -> Command {
        self.command(&self.printenv)
    }

    fn setenv_command(&self) -> Command {
        let mut command = self.command(&self.setenv);
        command.args(["-s", "-"]);
        command
    }
}

impl BootEnv for FwEnv {
    fn read(&self) -> io::Result<BTreeMap<String, String>> {
        let output = run_at_most(
            &mut self.printenv_command(),
            b"",
            self.timeout,
            "fw_printenv",
        )?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "fw_printenv failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(parse_printenv(&String::from_utf8_lossy(&output.stdout)))
    }

    fn write(&self, writes: &EnvWrites) -> io::Result<()> {
        if writes.is_empty() {
            return Ok(());
        }
        let script = script(writes)?;
        let output = run_at_most(
            &mut self.setenv_command(),
            script.as_bytes(),
            self.timeout,
            "fw_setenv",
        )?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "fw_setenv failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        let env = self.read()?;
        match unwritten(&env, writes) {
            None => Ok(()),
            Some(name) => Err(io::Error::other(format!(
                "fw_setenv did not set {name} as written"
            ))),
        }
    }
}

/// The first variable of `writes` that `env` does not hold as written.
pub(crate) fn unwritten<'a>(
    env: &BTreeMap<String, String>,
    writes: &'a EnvWrites,
) -> Option<&'a str> {
    writes
        .iter()
        .find(|(name, value)| {
            let now = env.get(*name).map_or("", String::as_str);
            now != *value
        })
        .map(|(name, _)| name)
}

/// `writes` as a `fw_setenv -s` script: one `name=value` line each, `name=`
/// to delete. Refused when a line would not read back as written.
fn script(writes: &EnvWrites) -> io::Result<String> {
    let mut script = String::new();
    for (name, value) in writes.iter() {
        let bad = |text: &str| text.contains(['\n', '\r', '\0']);
        if name.is_empty() || name.contains('=') || name.starts_with('#') || bad(name) || bad(value)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("cannot write the boot variable {name:?}={value:?}"),
            ));
        }
        if name.len() + 1 + value.len() > MAX_LINE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("the boot variable {name} is too long"),
            ));
        }
        script.push_str(name);
        script.push('=');
        script.push_str(value);
        script.push('\n');
    }
    Ok(script)
}

/// `fw_printenv`'s listing: `name=value` lines. A line without `=` belongs
/// to the value before it (a value that holds a line break).
fn parse_printenv(listing: &str) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    let mut last: Option<String> = None;
    for line in listing.lines() {
        match (line.split_once('='), &last) {
            (Some((name, value)), _) => {
                env.insert(name.to_owned(), value.to_owned());
                last = Some(name.to_owned());
            }
            (None, Some(name)) => {
                if let Some(value) = env.get_mut(name) {
                    value.push('\n');
                    value.push_str(line);
                }
            }
            (None, None) => {}
        }
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn the_device_uses_the_tools_with_their_default_configuration() {
        let env = FwEnv::new();

        assert_eq!(env.printenv_command().get_program(), "/usr/bin/fw_printenv");
        assert!(args(&env.printenv_command()).is_empty());
        assert_eq!(env.setenv_command().get_program(), "/usr/bin/fw_setenv");
        assert_eq!(args(&env.setenv_command()), ["-s", "-"]);
    }

    #[test]
    fn a_configuration_is_passed_to_both_tools() {
        let env = FwEnv::with_programs("p", "s", Some(PathBuf::from("fw.config")));

        assert_eq!(args(&env.printenv_command()), ["-c", "fw.config"]);
        assert_eq!(args(&env.setenv_command()), ["-c", "fw.config", "-s", "-"]);
    }

    #[test]
    fn a_script_sets_each_variable_on_its_own_line_and_deletes_with_an_empty_value() {
        let writes = EnvWrites::from([
            ("slot_b_tries", "3"),
            ("tt_trial", ""),
            ("slot_active", "b"),
        ]);

        assert_eq!(
            script(&writes).unwrap(),
            "slot_active=b\nslot_b_tries=3\ntt_trial=\n"
        );
    }

    #[test]
    fn a_variable_that_would_not_read_back_as_written_is_refused() {
        let long = "x".repeat(MAX_LINE);
        let bad = [
            ("", "1"),
            ("a=b", "1"),
            ("#comment", "1"),
            ("a\nb", "1"),
            ("a", "1\n2"),
            ("a", "1\r"),
            ("a", "1\0"),
            ("a", long.as_str()),
        ];
        for (name, value) in bad {
            let error = script(&EnvWrites::from([(name, value)])).unwrap_err();

            assert_eq!(
                error.kind(),
                io::ErrorKind::InvalidInput,
                "{name:?}={value:?}"
            );
        }
        // `=` in a value is fine: libubootenv splits at the first one.
        assert_eq!(script(&EnvWrites::from([("a", "b=c")])).unwrap(), "a=b=c\n");
    }

    #[test]
    fn a_listing_reads_as_its_variables() {
        let env =
            parse_printenv("bootcmd=ab_boot\nbootargs=a=b c\nnote=one\ntwo\nslot_a_tries=2\n");

        assert_eq!(env["bootcmd"], "ab_boot");
        assert_eq!(env["bootargs"], "a=b c");
        assert_eq!(env["note"], "one\ntwo");
        assert_eq!(env["slot_a_tries"], "2");
        assert_eq!(env.len(), 4);
        assert!(parse_printenv("").is_empty());
    }

    #[test]
    fn a_write_is_done_only_when_every_variable_reads_back_as_written() {
        let writes = EnvWrites::from([("slot_active", "b"), ("tt_trial", "")]);
        let env = |vars: &[(&str, &str)]| -> BTreeMap<String, String> {
            vars.iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect()
        };

        assert_eq!(unwritten(&env(&[("slot_active", "b")]), &writes), None);
        assert_eq!(
            unwritten(&env(&[("slot_active", "a")]), &writes),
            Some("slot_active")
        );
        assert_eq!(
            unwritten(&env(&[("slot_active", "b"), ("tt_trial", "b")]), &writes),
            Some("tt_trial")
        );
    }
}

/// With stand-in tools (shell scripts), and with libubootenv's own on a
/// file-backed environment where they are installed.
#[cfg(test)]
#[cfg(target_os = "linux")]
mod linux_tests {
    use super::*;
    use crate::os_update::boot_vars::{self, BootVars};
    use crate::os_update::slots::Booted;
    use protocol::{PackageIdentity, Sha256Hash, Slot, SoftwareVersion};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use test_support::TempFolder;

    fn tool(folder: &TempFolder, name: &str, body: &str) -> PathBuf {
        let path = folder.path().join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn a_fw_setenv_that_succeeds_without_setting_the_variables_fails_the_write() {
        // libubootenv's fw_setenv does this for a script line it cannot
        // apply.
        let folder = TempFolder::new("fw-env-ignored");
        let listing = folder.path().join("listing");
        fs::write(&listing, "slot_active=a\n").unwrap();
        let printenv = tool(
            &folder,
            "fw_printenv",
            &format!("cat {}", listing.display()),
        );
        let setenv = tool(&folder, "fw_setenv", "cat > /dev/null");
        let env = FwEnv::with_programs(printenv, setenv, None);

        let error = env
            .write(&EnvWrites::from([("slot_active", "b")]))
            .unwrap_err();

        assert!(error.to_string().contains("slot_active"), "{error}");
        // Writing what is there already is fine.
        env.write(&EnvWrites::from([("slot_active", "a"), ("tt_trial", "")]))
            .unwrap();
    }

    #[test]
    fn a_tool_that_fails_fails_the_read_or_write() {
        let folder = TempFolder::new("fw-env-fails");
        let printenv = tool(
            &folder,
            "fw_printenv",
            "echo 'Cannot read environment' >&2; exit 243",
        );
        let setenv = tool(&folder, "fw_setenv", "cat > /dev/null; exit 1");
        let env = FwEnv::with_programs(printenv, setenv, None);

        assert!(
            env.read()
                .unwrap_err()
                .to_string()
                .contains("Cannot read environment")
        );
        assert!(env.write(&EnvWrites::from([("a", "1")])).is_err());
    }

    #[test]
    fn a_tool_that_hangs_is_killed_and_fails_the_read_or_write() {
        let folder = TempFolder::new("fw-env-hangs");
        let printenv = tool(&folder, "fw_printenv", "exec sleep 30");
        let setenv = tool(&folder, "fw_setenv", "exec sleep 30");
        let env =
            FwEnv::with_programs(printenv, setenv, None).with_timeout(Duration::from_millis(200));
        let started = std::time::Instant::now();

        assert_eq!(env.read().unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(
            env.write(&EnvWrites::from([("a", "1")]))
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn the_script_reaches_fw_setenv_on_its_standard_input() {
        let folder = TempFolder::new("fw-env-script");
        let seen = folder.path().join("seen");
        let printenv = tool(&folder, "fw_printenv", &format!("cat {}", seen.display()));
        let setenv = tool(&folder, "fw_setenv", &format!("cat > {}", seen.display()));
        let env = FwEnv::with_programs(printenv, setenv, None);

        env.write(&EnvWrites::from([
            ("slot_active", "b"),
            ("slot_b_tries", "3"),
        ]))
        .unwrap();

        assert_eq!(
            fs::read_to_string(&seen).unwrap(),
            "slot_active=b\nslot_b_tries=3\n"
        );
    }

    /// Needs libubootenv's `fw_printenv` and `fw_setenv` (or wrappers that
    /// run the Device's under qemu) in the folder `TT_FW_TOOLS` names.
    #[test]
    #[ignore = "needs libubootenv's tools in TT_FW_TOOLS"]
    fn libubootenv_reads_and_writes_a_file_backed_environment() {
        let tools = PathBuf::from(std::env::var_os("TT_FW_TOOLS").expect("TT_FW_TOOLS"));
        let folder = TempFolder::new("fw-env-libubootenv");
        let file = folder.path().join("uboot.env");
        fs::write(&file, vec![0; 0x10000]).unwrap();
        let config = folder.path().join("fw_env.config");
        fs::write(&config, format!("{} 0x0000 0x10000\n", file.display())).unwrap();
        // A first environment from a default one, as U-Boot would save it.
        let default = folder.path().join("default.env");
        fs::write(&default, "bootcmd=ab_boot\nslot_a_tries=2\n").unwrap();
        let status = Command::new(tools.join("fw_setenv"))
            .arg("-c")
            .arg(&config)
            .arg("-f")
            .arg(&default)
            .args(["-s", "/dev/null"])
            .status()
            .unwrap();
        assert!(status.success());
        let env = FwEnv::with_programs(
            tools.join("fw_printenv"),
            tools.join("fw_setenv"),
            Some(config),
        );
        let os = PackageIdentity {
            version: SoftwareVersion::new(0, 2, 0),
            sha256: Sha256Hash([0x5a; 32]),
        };

        assert_eq!(env.read().unwrap()["bootcmd"], "ab_boot");

        env.write(&boot_vars::switch_to(
            Booted::assume(Slot::A).inactive(),
            os,
        ))
        .unwrap();
        let switched = env.read().unwrap();
        assert_eq!(BootVars(&switched).active(), Slot::B);
        assert_eq!(BootVars(&switched).trial(), Some(Slot::B));
        assert_eq!(BootVars(&switched).os(Slot::B), Some(os));
        assert_eq!(BootVars(&switched).tries(Slot::B), 3);
        assert_eq!(switched["slot_a_tries"], "2");

        env.write(&boot_vars::confirm(Booted::assume(Slot::B)))
            .unwrap();
        let confirmed = env.read().unwrap();
        assert!(!confirmed.contains_key("tt_trial"));
        assert_eq!(BootVars(&confirmed).os(Slot::B), Some(os));

        // A damaged environment (no default file on the Device): neither
        // read nor written.
        fs::write(&file, vec![0; 0x10000]).unwrap();
        assert!(env.read().is_err());
        assert!(
            env.write(&boot_vars::confirm(Booted::assume(Slot::B)))
                .is_err()
        );
    }
}
