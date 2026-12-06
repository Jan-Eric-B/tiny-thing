//! How the Device programs talk to systemd (ticket 20): `READY=1` once they
//! serve, and `WATCHDOG=1` heartbeats while they work, so that systemd
//! (`WatchdogSec=`) kills and restarts a program that hangs instead of
//! crashing. These are plain `sd_notify` datagrams to `$NOTIFY_SOCKET`,
//! written with the standard library, so there is no crate to trust and
//! nothing to link.
//!
//! Outside systemd (the Simulator, tests) `$NOTIFY_SOCKET` is not set and
//! everything here does nothing.
//!
//! This crate only sends. *When* to send a heartbeat is the program's own
//! business, and it must come from the loop that does the work, never from a
//! thread of its own: a thread of its own would keep beating while the work
//! hangs, which defeats the watchdog.

mod supervisor;
mod systemd;

pub use supervisor::{Notify, Supervisor, heartbeat_interval_from_env};
pub use systemd::SystemdNotifier;
