//! Who reboots the Device once an OS update has switched Slots: systemd on
//! the Device, nobody in the Simulator, a fake in tests.

use crate::subprocess::wait_at_most;
use std::fmt;
use std::io;
use std::process::{Command, Stdio};
use std::time::Duration;

/// How long `systemctl reboot` may take before it counts as failed: it only
/// queues the reboot, unless systemd itself does not answer.
const SYSTEMCTL_TIMEOUT: Duration = Duration::from_secs(10);

/// Reboots the Device. Called off the Device daemon's loop
/// (`spawn_blocking`), so it may block briefly; it returns once the reboot
/// is under way, and the Device daemon is stopped by it some moments later.
/// An error says the reboot did not start: the Device daemon tries again.
pub trait Rebooter: Send + Sync + fmt::Debug {
    fn reboot(&self) -> io::Result<()>;
}

/// systemd's reboot: `systemctl reboot`, which stops every unit in order
/// (the Device daemon too) and syncs the file systems.
#[derive(Debug, Clone)]
pub struct SystemdRebooter {
    /// `systemctl`, or a stand-in in tests.
    program: &'static str,
}

impl Default for SystemdRebooter {
    fn default() -> Self {
        Self {
            program: "systemctl",
        }
    }
}

impl Rebooter for SystemdRebooter {
    fn reboot(&self) -> io::Result<()> {
        tracing::info!("rebooting the Device");
        let mut child = Command::new(self.program)
            .arg("reboot")
            .stdin(Stdio::null())
            .spawn()?;
        let status = wait_at_most(&mut child, SYSTEMCTL_TIMEOUT, "systemctl")?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "systemctl reboot failed: {status}"
            )))
        }
    }
}

/// Reboots nothing: the Simulator. An OS update there is written and
/// switched, and boots only once the Device is rebooted by hand.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoRebooter;

impl Rebooter for NoRebooter {
    fn reboot(&self) -> io::Result<()> {
        tracing::info!("no rebooter: reboot the Device by hand");
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_reboot_fails_when_systemctl_fails_or_cannot_run() {
        let with = |program| SystemdRebooter { program };

        assert!(with("true").reboot().is_ok());
        assert!(with("false").reboot().is_err());
        assert!(with("/nonexistent/systemctl").reboot().is_err());
    }
}
