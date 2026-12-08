//! Test helpers shared by the workspace's integration tests: the real Device
//! daemon on loopback ports (also one that applies App updates, with a fake
//! systemd and scripted stand-in Device apps: [`start_device_daemon_with_app_updates`]),
//! a paused clock kept still while messages travel over them, a capture of
//! what is logged, a temporary folder, and a Device's boot for OS updates
//! ([`FakeBoot`]: its boot environment, its Slots, and U-Boot's choice of
//! Slot) with its OS update history ([`FakeHistory`]).
//!
//! A dev-dependency only. It depends on `device-daemon`, which also uses it in
//! its own integration tests; Cargo allows that cycle for dev-dependencies,
//! and the integration tests link the one `device-daemon` library either way.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

mod app_updates;
mod fake_boot;
mod fake_history;
mod held;
mod log_capture;
mod os_updates;
mod temp_folder;

pub use app_updates::{
    AppUpdateDaemon, BUILTIN_APP, FakeSupervisor, StandIn, TRUSTED_KEY_SEED,
    start_device_daemon_with_app_updates, start_device_daemon_with_os_updates,
};
pub use fake_boot::{EnvCut, FAKE_BOOT_PARTITION, FAKE_ROOT_PARTITION, FLASHED_VERSION, FakeBoot};
pub use fake_history::{FakeHistory, SaveCut};
pub use held::Held;
pub use log_capture::{LogCapture, capture_logs};
pub use os_updates::FakeRebooter;
pub use temp_folder::TempFolder;

use device_crash::CrashDir;
use device_daemon::{BacklightOutput, DaemonConfig, DeviceDaemon, RamLog};
use protocol::Backlight;
use std::io::Write;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// How long a test waits for something that should happen at once.
pub const PATIENCE: Duration = Duration::from_secs(5);

/// How long a clock kept still ([`keep_clock_still`]) may stay so in real
/// time before the test process ends with an error: far longer than any test
/// holds it, so only a hang gets there.
const STILL_WATCHDOG: Duration = Duration::from_secs(60);

/// Keeps a paused clock still while messages travel over the loopback
/// connections, so it moves only by `tokio::time::advance`, until the
/// returned guard is dropped. On its own, Tokio moves a paused clock to the
/// next timer whenever the runtime waits, also for I/O, which would let
/// timers run out by themselves. A running blocking task keeps it still, and
/// this one runs as long as the guard lives: a hold that let go earlier
/// (after a fixed time) would let timers run out in the middle of a slow
/// test.
///
/// A test that hangs with the clock held (waiting for something that never
/// comes, which a paused clock cannot time out) would hang for good, so
/// after [`STILL_WATCHDOG`] of real time the hold ends the test process with
/// a message. It exits the process because a panic on the blocking thread
/// would reach no test.
pub fn keep_clock_still() -> ClockStill {
    let (release, released) = std::sync::mpsc::channel::<()>();
    // The blocking thread has no name of its own: ask for the test's now.
    let test = std::thread::current().name().unwrap_or("a test").to_owned();
    tokio::task::spawn_blocking(move || {
        if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
            released.recv_timeout(STILL_WATCHDOG)
        {
            // Straight to the stderr handle: libtest's output capture would
            // keep `eprintln!` in a buffer that `process::exit` drops.
            let message = format!(
                "{test} held its paused clock for more than {STILL_WATCHDOG:?} of real time: it hangs\n"
            );
            let _ = std::io::stderr().write_all(message.as_bytes());
            std::process::exit(101);
        }
    });
    ClockStill(release)
}

/// Holds a paused clock still until dropped ([`keep_clock_still`]).
#[must_use = "the clock moves again as soon as the guard is dropped"]
#[derive(Debug)]
pub struct ClockStill(
    #[expect(dead_code, reason = "dropping it ends the hold")] std::sync::mpsc::Sender<()>,
);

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

impl RunningDaemon {
    /// Runs `daemon` in a task of its own.
    pub fn spawn(daemon: DeviceDaemon) -> Self {
        let tray_address = daemon.tray_address().unwrap();
        let app_address = daemon.app_address().unwrap();
        let task = tokio::spawn(async move {
            daemon.run().await;
        });
        Self {
            tray_address,
            app_address,
            task,
        }
    }

    /// Stops the Device daemon and waits until it has let go of its
    /// sockets and connections.
    pub async fn stop(mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }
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
    start_device_daemon_with(
        tray_address,
        Arc::new(device_daemon::LoggingBacklight),
        None,
    )
    .await
}

/// A Device daemon on loopback ports of its own that answers a request for
/// its logs with what is in `ram` and the crash reports in `crashes`.
pub async fn start_device_daemon_with_logs(
    ram: RamLog,
    crashes: Option<CrashDir>,
) -> RunningDaemon {
    start_device_daemon_with(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        Arc::new(device_daemon::LoggingBacklight),
        Some((ram, crashes)),
    )
    .await
}

/// A Device daemon on loopback ports of its own that applies the backlight to
/// `backlight`, for a test to observe.
pub async fn start_device_daemon_with_backlight(
    backlight: Arc<dyn BacklightOutput>,
) -> RunningDaemon {
    start_device_daemon_with(SocketAddr::from(([127, 0, 0, 1], 0)), backlight, None).await
}

async fn start_device_daemon_with(
    tray_address: SocketAddr,
    backlight: Arc<dyn BacklightOutput>,
    logs: Option<(RamLog, Option<CrashDir>)>,
) -> RunningDaemon {
    let loopback_any_port = SocketAddr::from(([127, 0, 0, 1], 0));
    let daemon = DeviceDaemon::bind_with(
        &DaemonConfig {
            tray_address,
            tray_interface: None,
            app_address: loopback_any_port,
        },
        backlight,
    )
    .await
    .unwrap();
    let daemon = match logs {
        Some((ram, crashes)) => daemon.with_logs(ram, crashes),
        None => daemon,
    };
    RunningDaemon::spawn(daemon)
}

/// A [`BacklightOutput`] that records every backlight it is given, for the
/// [`BacklightLog`] that comes with it.
#[derive(Debug)]
pub struct RecordingBacklight {
    set: mpsc::UnboundedSender<Backlight>,
}

impl BacklightOutput for RecordingBacklight {
    fn set(&self, backlight: Backlight) {
        // A test that stopped listening has nothing more to check.
        let _ = self.set.send(backlight);
    }
}

/// What a [`RecordingBacklight`] was given, in order.
#[derive(Debug)]
pub struct BacklightLog {
    set: mpsc::UnboundedReceiver<Backlight>,
}

impl BacklightLog {
    /// The next backlight set, failing the test after [`PATIENCE`].
    pub async fn next(&mut self) -> Backlight {
        tokio::time::timeout(PATIENCE, self.set.recv())
            .await
            .expect("no backlight was set")
            .expect("the recording backlight is gone")
    }

    /// Everything set that nobody has taken yet, without waiting.
    pub fn pending(&mut self) -> Vec<Backlight> {
        std::iter::from_fn(|| self.set.try_recv().ok()).collect()
    }
}

/// A [`RecordingBacklight`] and the log of what it is given.
pub fn recording_backlight() -> (Arc<RecordingBacklight>, BacklightLog) {
    let (set, log) = mpsc::unbounded_channel();
    (
        Arc::new(RecordingBacklight { set }),
        BacklightLog { set: log },
    )
}
