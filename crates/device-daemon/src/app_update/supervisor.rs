//! Who starts the Device app again after the Device daemon switched it
//! (ADR-0010): systemd on the Device, nobody in the Simulator, a fake in tests.

use std::fmt;
use std::process::Command;

/// Starts the Device app again, from the program the `current` link names
/// (else the built-in copy). Called off the Device daemon's loop
/// (`spawn_blocking`), so it may block briefly; it must not wait for the
/// Device app to come up: the trial watches for that.
pub trait AppSupervisor: Send + Sync + fmt::Debug {
    fn restart(&self);
}

/// The Device app's systemd unit: clears a failed state (a crash loop may have
/// left one), then queues a restart without waiting for it.
#[derive(Debug, Clone)]
pub struct SystemdSupervisor {
    unit: String,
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
        Self { unit: unit.into() }
    }

    fn systemctl(&self, arguments: &[&str]) {
        match Command::new("systemctl")
            .args(arguments)
            .arg(&self.unit)
            .status()
        {
            Ok(status) if status.success() => {}
            Ok(status) => {
                tracing::error!(?arguments, unit = self.unit, %status, "systemctl failed")
            }
            Err(error) => {
                tracing::error!(?arguments, unit = self.unit, %error, "cannot run systemctl");
            }
        }
    }
}

impl AppSupervisor for SystemdSupervisor {
    fn restart(&self) {
        tracing::info!(unit = self.unit, "restarting the Device app");
        self.systemctl(&["reset-failed"]);
        self.systemctl(&["--no-block", "restart"]);
    }
}

/// Starts nothing: the Simulator, where the Device app is started by hand.
/// A trial then passes only once it is started again by hand.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSupervisor;

impl AppSupervisor for NoSupervisor {
    fn restart(&self) {
        tracing::info!("no supervisor: start the Device app again by hand");
    }
}
