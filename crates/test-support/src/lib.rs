//! Test helpers shared by the workspace's integration tests: the real Device
//! daemon on loopback ports, and a paused clock kept still while messages
//! travel over them.
//!
//! A dev-dependency only. It depends on `device-daemon`, which also uses it in
//! its own integration tests; Cargo allows that cycle for dev-dependencies,
//! and the integration tests link the one `device-daemon` library either way.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_daemon::{DaemonConfig, DeviceDaemon};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::task::JoinHandle;

/// How long a test waits for something that should happen at once.
pub const PATIENCE: Duration = Duration::from_secs(5);

/// Keeps a paused clock still while messages travel over the loopback
/// connections, so it moves only by `tokio::time::advance`, until the
/// returned sender is dropped. On its own, Tokio moves a paused clock to the
/// next timer whenever the runtime waits, also for I/O, which would let
/// timers run out by themselves. A running blocking task keeps it still; this
/// one lets go after [`PATIENCE`] of real time, so a test waiting for
/// something that never comes still fails instead of hanging.
pub fn keep_clock_still() -> std::sync::mpsc::Sender<()> {
    let (release, released) = std::sync::mpsc::channel::<()>();
    tokio::task::spawn_blocking(move || {
        let _ = released.recv_timeout(PATIENCE);
    });
    release
}

/// Moves a clock kept still ([`keep_clock_still`]) on by `step`, then lets
/// the runtime wait a moment of real time with the clock still, so the
/// timers that fall due run and the messages they send travel over loopback
/// and are read before the clock moves again. `tokio::time::advance` alone
/// does neither: timers fire and I/O is read only once the runtime waits.
pub async fn advance_and_settle(step: Duration) {
    tokio::time::advance(step).await;
    tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(20)))
        .await
        .unwrap();
}

/// A Device daemon running in the test process, stopped when dropped.
pub struct RunningDaemon {
    pub tray_address: SocketAddr,
    pub app_address: SocketAddr,
    task: JoinHandle<()>,
}

impl Drop for RunningDaemon {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A Device daemon on loopback ports of its own.
pub async fn start_device_daemon() -> RunningDaemon {
    start_device_daemon_at(SocketAddr::from(([127, 0, 0, 1], 0))).await
}

/// A Device daemon that listens for the Tray app at `tray_address`, as one
/// that starts (again) where the Tray app looks for it.
pub async fn start_device_daemon_at(tray_address: SocketAddr) -> RunningDaemon {
    let loopback_any_port = SocketAddr::from(([127, 0, 0, 1], 0));
    let daemon = DeviceDaemon::bind(&DaemonConfig {
        tray_address,
        app_address: loopback_any_port,
    })
    .await
    .unwrap();
    let tray_address = daemon.tray_address().unwrap();
    let app_address = daemon.app_address().unwrap();
    let task = tokio::spawn(async move {
        daemon.run().await;
    });
    RunningDaemon {
        tray_address,
        app_address,
        task,
    }
}
