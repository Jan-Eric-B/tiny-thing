//! What a program is told by its supervisor, and how it answers.

use crate::SystemdNotifier;
use std::sync::Arc;
use std::time::Duration;

/// Where `READY=1` and the heartbeats go. A fake in tests; systemd on the
/// Device ([`SystemdNotifier`]).
pub trait Notify: Send + Sync {
    /// The program has started up and serves.
    fn ready(&self);
    /// The program is alive and working.
    fn heartbeat(&self);
}

/// The program's side of systemd's supervision: whom to tell, and how often
/// a heartbeat is due. [`Supervisor::none`] tells no one.
#[derive(Clone)]
pub struct Supervisor {
    /// `None` is the one way of being off: then no heartbeat is due either.
    notify: Option<Arc<dyn Notify>>,
    heartbeat_every: Option<Duration>,
}

impl Supervisor {
    pub fn new(notify: Arc<dyn Notify>, heartbeat_every: Option<Duration>) -> Self {
        Self {
            notify: Some(notify),
            heartbeat_every,
        }
    }

    /// No supervisor: nothing is sent and no heartbeat is due.
    pub fn none() -> Self {
        Self {
            notify: None,
            heartbeat_every: None,
        }
    }

    /// The supervisor systemd set up for this process, or none outside
    /// systemd (no `$NOTIFY_SOCKET`). The heartbeat is due at half the
    /// unit's `WatchdogSec=`, which systemd hands over as `$WATCHDOG_USEC`,
    /// so the timeout is written in the unit file only. Logs what it found,
    /// so that the logs show a program ran under a watchdog: a program the
    /// watchdog kills leaves no Crash report (`SIGABRT` bypasses the panic
    /// hook). Call it once logging is set up.
    pub fn from_environment() -> Self {
        let Some(notifier) = SystemdNotifier::from_environment() else {
            return Self::none();
        };
        let variable = |name| std::env::var(name).ok();
        let watchdog_usec = variable("WATCHDOG_USEC");
        let heartbeat_every = heartbeat_interval_from_env(
            watchdog_usec.as_deref(),
            variable("WATCHDOG_PID").as_deref(),
            std::process::id(),
        );
        match heartbeat_every {
            Some(every) => tracing::info!(
                watchdog_usec,
                heartbeat_every_ms = every.as_millis(),
                "supervised by systemd, under a watchdog"
            ),
            None => tracing::info!("supervised by systemd, no watchdog"),
        }
        Self::new(Arc::new(notifier), heartbeat_every)
    }

    /// Tells systemd the program has started up and serves.
    pub fn ready(&self) {
        if let Some(notify) = &self.notify {
            notify.ready();
        }
    }

    /// Tells systemd the program is alive. Call it from the loop that does
    /// the work, every [`heartbeat_every`](Self::heartbeat_every).
    pub fn heartbeat(&self) {
        if let Some(notify) = &self.notify {
            notify.heartbeat();
        }
    }

    /// How often a heartbeat is due, or `None` when the unit has no
    /// `WatchdogSec=`.
    pub fn heartbeat_every(&self) -> Option<Duration> {
        self.heartbeat_every
    }
}

impl std::fmt::Debug for Supervisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Supervisor")
            .field("on", &self.notify.is_some())
            .field("heartbeat_every", &self.heartbeat_every)
            .finish_non_exhaustive()
    }
}

/// How often a heartbeat is due for the watchdog systemd described in
/// `$WATCHDOG_USEC` and `$WATCHDOG_PID` (what `sd_watchdog_enabled` reads):
/// half the timeout, as `sd_watchdog_enabled(3)` advises. `None` when there
/// is no watchdog, or it is meant for another process.
pub fn heartbeat_interval_from_env(
    usec: Option<&str>,
    pid: Option<&str>,
    own_pid: u32,
) -> Option<Duration> {
    if let Some(pid) = pid
        && pid.parse() != Ok(own_pid)
    {
        return None;
    }
    let usec: u64 = usec?.parse().ok().filter(|usec| *usec > 0)?;
    Some(Duration::from_micros(usec / 2))
}
