//! Who starts the Device app again after the Device daemon switched it
//! (ADR-0010): systemd on the Device, nobody in the Simulator, a fake in tests.

use crate::subprocess::wait_at_most;
use std::fmt;
use std::io;
use std::process::{Command, Stdio};
use std::time::Duration;

/// How long a `systemctl` call may take before it counts as failed: with
/// `--no-block` it returns at once, unless systemd itself does not answer.
const SYSTEMCTL_TIMEOUT: Duration = Duration::from_secs(10);

/// Starts the Device app again, from the program the `current` link names
/// (else the built-in copy). Called off the Device daemon's loop
/// (`spawn_blocking`), so it may block briefly; it must not wait for the
/// Device app to come up: the trial watches for that. An error says the
/// restart did not happen: the Device daemon tries again.
pub trait AppSupervisor: Send + Sync + fmt::Debug {
    fn restart(&self) -> io::Result<()>;
}

/// The Device app's systemd unit: clears a failed state (a crash loop may have
/// left one), then queues a restart without waiting for it.
#[derive(Debug, Clone)]
pub struct SystemdSupervisor {
    unit: String,
    /// `systemctl`, or a stand-in in tests.
    program: &'static str,
}

/// The unit that runs the Device app on the Device.
pub const DEVICE_APP_UNIT: &str = "tinything-app";

impl Default for SystemdSupervisor {
    fn default() -> Self {
        Self::new(DEVICE_APP_UNIT)
    }
}

impl SystemdSupervisor {
    #[must_use]
    pub fn new(unit: impl Into<String>) -> Self {
        Self {
            unit: unit.into(),
            program: "systemctl",
        }
    }

    /// Runs `systemctl <arguments> <unit>`; an error unless it ran and
    /// succeeded within [`SYSTEMCTL_TIMEOUT`].
    fn systemctl(&self, arguments: &[&str]) -> io::Result<()> {
        let mut child = Command::new(self.program)
            .args(arguments)
            .arg(&self.unit)
            .stdin(Stdio::null())
            .spawn()?;
        let status = wait_at_most(&mut child, SYSTEMCTL_TIMEOUT, "systemctl")?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "systemctl {} {} failed: {status}",
                arguments.join(" "),
                self.unit
            )))
        }
    }
}

impl AppSupervisor for SystemdSupervisor {
    fn restart(&self) -> io::Result<()> {
        tracing::info!(unit = self.unit, "restarting the Device app");
        // Only a help for the restart: a unit that is not failed is fine.
        if let Err(error) = self.systemctl(&["reset-failed"]) {
            tracing::warn!(%error, unit = self.unit, "cannot reset the Device app's failed state");
        }
        self.systemctl(&["--no-block", "restart"])
    }
}

/// Starts nothing: the Simulator, where the Device app is started by hand.
/// A trial then passes only once it is started again by hand.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSupervisor;

impl AppSupervisor for NoSupervisor {
    fn restart(&self) -> io::Result<()> {
        tracing::info!("no supervisor: start the Device app again by hand");
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn with_program(program: &'static str) -> SystemdSupervisor {
        SystemdSupervisor {
            program,
            ..SystemdSupervisor::default()
        }
    }

    #[test]
    fn a_restart_fails_when_systemctl_fails_or_cannot_run() {
        assert!(with_program("true").restart().is_ok());
        assert!(with_program("false").restart().is_err());
        assert!(with_program("/nonexistent/systemctl").restart().is_err());
    }
}
