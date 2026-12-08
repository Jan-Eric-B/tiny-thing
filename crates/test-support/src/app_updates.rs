//! A Device daemon that applies App updates, in a temporary folder, with a
//! fake systemd ([`FakeSupervisor`]) whose stand-in Device apps connect on
//! the local socket as scripted ([`StandIn`]).
//!
//! ```ignore
//! let daemon = start_device_daemon_with_app_updates().await;
//! let package = daemon.package(b"new app", SoftwareVersion::new(0, 3, 0));
//! daemon.supervisor().script(package.payload(), StandIn::Good(SoftwareVersion::new(0, 3, 0)));
//! // Connect a Tray app to `daemon.tray_address()` and send `package`.
//! ```
//!
//! Tests that check the trial's timing use a paused clock kept still
//! ([`keep_clock_still`](crate::keep_clock_still)): the stand-ins wait for
//! the Device daemon in real time, so they never move it.

use crate::held::{Held, HoldPoint};
use crate::os_updates::{FakeRebooter, OsParts};
use crate::{FakeBoot, FakeHistory, PATIENCE, RunningDaemon, TempFolder};
use app_package::{AppInfo, Package, SigningKey, TrustedKeys};
use device_daemon::app_update::DEVICE_TARGET;
use device_daemon::{
    AppDir, AppSupervisor, AppUpdateConfig, DEVICE_DAEMON_VERSION, DaemonConfig, DeviceDaemon,
    LoggingBacklight,
};
use protocol::local::{AppMessage, DaemonMessage, LOCAL_PROTOCOL_VERSION};
use protocol::{MessageReader, MessageWriter, SoftwareVersion};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

/// The program of the built-in Device app copy the helper writes; its
/// stand-in is [`StandIn::Good`] at [`DEVICE_DAEMON_VERSION`] unless scripted
/// otherwise.
pub const BUILTIN_APP: &[u8] = b"the built-in Device app";

/// The seed of the Device update key the helper's Device daemon trusts.
pub const TRUSTED_KEY_SEED: [u8; 32] = [7; 32];

/// How a stand-in Device app behaves once started. Each one that connects
/// sends its version first, as the real Device app does, and reconnects like
/// it when its link ends (the Device daemon restarted).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandIn {
    /// Reports the version, says it has drawn, keeps its link.
    Good(SoftwareVersion),
    /// Reports the version, then ends its link (and does not come back).
    CrashesOnStart(SoftwareVersion),
    /// Never connects.
    Hangs,
    /// Reports the version and keeps its link, but never says it has drawn.
    NeverDrawn(SoftwareVersion),
}

/// A fake systemd for the Device app: on every (re)start it stops the
/// stand-in running and starts the one scripted for the program `current`
/// names ([`AppDir::current_program`]).
#[derive(Debug)]
pub struct FakeSupervisor {
    app_dir: AppDir,
    runtime: Handle,
    app_address: Arc<Mutex<Option<SocketAddr>>>,
    /// How many links stand-ins have made, counted once they said hello.
    links: Arc<AtomicUsize>,
    /// Where restarts wait ([`FakeSupervisor::hold_restarts`]).
    restarts_held: HoldPoint,
    inner: Mutex<FakeState>,
}

#[derive(Debug, Default)]
struct FakeState {
    scripts: Vec<(Vec<u8>, StandIn)>,
    running: Option<JoinHandle<()>>,
    restarts: usize,
    started: Vec<StandIn>,
    /// The next restart does not happen.
    miss_next: bool,
    /// How many restarts fail from now on.
    failing: usize,
}

impl FakeSupervisor {
    fn new(app_dir: AppDir) -> Self {
        Self {
            app_dir,
            runtime: Handle::current(),
            app_address: Arc::default(),
            links: Arc::default(),
            restarts_held: HoldPoint::default(),
            inner: Mutex::default(),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The Device app whose program is `program` behaves as `stand_in`.
    /// Unscripted programs are [`StandIn::Good`] at [`DEVICE_DAEMON_VERSION`].
    pub fn script(&self, program: &[u8], stand_in: StandIn) {
        self.state().scripts.push((program.to_vec(), stand_in));
    }

    /// Holds every restart the Device daemon asks for until the returned
    /// guard is dropped, as a slow `systemctl` would: the Device app running
    /// meanwhile goes on.
    pub fn hold_restarts(&self) -> Held {
        self.restarts_held.hold()
    }

    /// The next restart the Device daemon asks for does not happen (nor
    /// counts), as when the Device daemon stops just before it asks systemd.
    /// Stop it then with [`AppUpdateDaemon::restart`].
    pub fn miss_next_restart(&self) {
        self.state().miss_next = true;
    }

    /// The next `count` restarts the Device daemon asks for fail, as when
    /// `systemctl` cannot run: nothing is started, and they do not count.
    pub fn fail_next_restarts(&self, count: usize) {
        self.state().failing = count;
    }

    /// How often the Device daemon had the Device app started again.
    pub fn restarts(&self) -> usize {
        self.state().restarts
    }

    /// How many links stand-ins have made so far, counted once they said
    /// hello; wait for the next one with [`linked_after`](Self::linked_after).
    pub fn links(&self) -> usize {
        self.links.load(Ordering::SeqCst)
    }

    /// Every stand-in started so far, the first one at boot.
    pub fn started(&self) -> Vec<StandIn> {
        self.state().started.clone()
    }

    /// Starts the Device app as systemd does at boot, stopping one running.
    pub fn start(&self) {
        let program = std::fs::read(self.app_dir.current_program()).unwrap_or_default();
        let mut state = self.state();
        let stand_in = state
            .scripts
            .iter()
            .rev()
            .find(|(scripted, _)| *scripted == program)
            .map_or(StandIn::Good(DEVICE_DAEMON_VERSION), |(_, stand_in)| {
                *stand_in
            });
        if let Some(running) = state.running.take() {
            running.abort();
        }
        state.started.push(stand_in);
        let address = Arc::clone(&self.app_address);
        let links = Arc::clone(&self.links);
        state.running = Some(self.runtime.spawn(run_stand_in(stand_in, address, links)));
    }

    /// Whether the Device app running links to the Device daemon again
    /// whenever its link ends.
    fn reconnects(&self) -> bool {
        let state = self.state();
        state.running.is_some()
            && matches!(
                state.started.last(),
                Some(StandIn::Good(_) | StandIn::NeverDrawn(_))
            )
    }

    /// Waits in real time, the clock kept still, until a stand-in has made
    /// more than `links` links; fails the test after [`PATIENCE`]. A refused
    /// connection takes Windows about two seconds, during which a test
    /// moving the clock would leave the Device app behind.
    pub async fn linked_after(&self, links: usize) {
        let start = std::time::Instant::now();
        while self.links.load(Ordering::SeqCst) <= links {
            assert!(
                start.elapsed() < PATIENCE,
                "the Device app did not link to the Device daemon"
            );
            real_sleep(Duration::from_millis(5)).await;
        }
    }

    /// Stops the Device app running, if one is.
    pub fn stop(&self) {
        if let Some(running) = self.state().running.take() {
            running.abort();
        }
    }
}

impl Drop for FakeSupervisor {
    fn drop(&mut self) {
        self.stop();
    }
}

impl AppSupervisor for FakeSupervisor {
    fn restart(&self) -> std::io::Result<()> {
        self.restarts_held.pass();
        {
            let mut state = self.state();
            if std::mem::take(&mut state.miss_next) {
                return Ok(());
            }
            if state.failing > 0 {
                state.failing -= 1;
                return Err(std::io::Error::other("the fake systemctl failed"));
            }
            state.restarts += 1;
        }
        self.start();
        Ok(())
    }
}

async fn run_stand_in(
    stand_in: StandIn,
    address: Arc<Mutex<Option<SocketAddr>>>,
    links: Arc<AtomicUsize>,
) {
    let version = match stand_in {
        StandIn::Hangs => return std::future::pending().await,
        StandIn::Good(version)
        | StandIn::CrashesOnStart(version)
        | StandIn::NeverDrawn(version) => version,
    };
    loop {
        let target = *address.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(stream) = connect(target).await else {
            real_sleep(Duration::from_millis(10)).await;
            continue;
        };
        let (read, write) = stream.into_split();
        let mut writer = MessageWriter::<_, AppMessage>::new(write);
        if writer.send(&AppMessage::Version(version)).await.is_err() {
            continue;
        }
        let mut reader = MessageReader::<_, DaemonMessage>::new(read);
        match stand_in {
            StandIn::CrashesOnStart(_) => {
                // Ends its side first (dropping the write half sends a FIN
                // after the version) and reads to the end: a socket closed
                // with unread data resets the connection, and the reset
                // can discard the version before the Device daemon reads it.
                drop(writer);
                while let Ok(Some(_)) = reader.recv().await {}
                return;
            }
            StandIn::Good(_) if writer.send(&AppMessage::Drawn).await.is_err() => continue,
            _ => {}
        }
        links.fetch_add(1, Ordering::SeqCst);
        while let Ok(Some(_)) = reader.recv().await {}
    }
}

async fn connect(address: Option<SocketAddr>) -> Option<TcpStream> {
    TcpStream::connect(address?).await.ok()
}

/// Waits in real time, keeping a paused clock still meanwhile.
async fn real_sleep(duration: Duration) {
    let _ = tokio::task::spawn_blocking(move || std::thread::sleep(duration)).await;
}

/// A Device daemon that applies App updates ([module docs](self)), stopped
/// with its Device app and its folder removed when dropped.
pub struct AppUpdateDaemon {
    daemon: Option<RunningDaemon>,
    /// The Device daemon's addresses while it is powered off
    /// ([`AppUpdateDaemon::power_off`]).
    powered_off: Option<(SocketAddr, SocketAddr)>,
    supervisor: Arc<FakeSupervisor>,
    app_dir: AppDir,
    key: SigningKey,
    /// With OS updates ([`start_device_daemon_with_os_updates`]).
    pub(crate) os: Option<OsParts>,
    /// The running Device daemon's App and OS updates.
    handles: Option<(device_daemon::AppUpdates, Option<device_daemon::OsUpdates>)>,
    // Last: removed after everything that uses it has stopped.
    _folder: TempFolder,
}

/// Starts a Device daemon on loopback ports of its own that applies App
/// updates in a new temporary folder: built-in copy [`BUILTIN_APP`], packages
/// trusted when signed by [`AppUpdateDaemon::signing_key`], the Device app
/// run by a [`FakeSupervisor`], which starts it at once (boot).
pub async fn start_device_daemon_with_app_updates() -> AppUpdateDaemon {
    start(None).await
}

/// [`start_device_daemon_with_app_updates`], that also applies OS updates
/// to `boot`: packages signed by the same key, the history a [`FakeHistory`]
/// in the temporary folder, the Device rebooted by a [`FakeRebooter`] (which
/// only counts).
pub async fn start_device_daemon_with_os_updates(boot: FakeBoot) -> AppUpdateDaemon {
    start(Some(boot)).await
}

async fn start(boot: Option<FakeBoot>) -> AppUpdateDaemon {
    let folder = TempFolder::new("app-updates");
    let builtin = folder.path().join("builtin-device-app");
    std::fs::write(&builtin, BUILTIN_APP).unwrap();
    let app_dir = AppDir::new(folder.path().join("opt"), builtin);
    let supervisor = Arc::new(FakeSupervisor::new(app_dir.clone()));
    let key = SigningKey::from_bytes(&TRUSTED_KEY_SEED);
    let loopback_any_port = SocketAddr::from(([127, 0, 0, 1], 0));
    let mut daemon = AppUpdateDaemon {
        daemon: None,
        powered_off: None,
        handles: None,
        supervisor,
        app_dir,
        key,
        os: boot.map(|boot| OsParts {
            history: FakeHistory::new(&folder.path().join("os"), &boot),
            boot,
            rebooter: Arc::new(FakeRebooter::default()),
        }),
        _folder: folder,
    };
    daemon
        .run_daemon(loopback_any_port, loopback_any_port)
        .await;
    daemon.supervisor.start();
    // Linked before the test begins, as on a Device that has booted.
    daemon.supervisor.linked_after(0).await;
    daemon
}

impl AppUpdateDaemon {
    pub fn tray_address(&self) -> SocketAddr {
        self.running().tray_address
    }

    pub fn app_address(&self) -> SocketAddr {
        self.running().app_address
    }

    /// The Device app's folder (`current_program`, `staging`, `root`).
    pub fn app_dir(&self) -> &AppDir {
        &self.app_dir
    }

    pub fn supervisor(&self) -> &FakeSupervisor {
        &self.supervisor
    }

    /// The key the Device daemon trusts.
    pub fn signing_key(&self) -> &SigningKey {
        &self.key
    }

    /// A package of `program` at `version` the Device daemon accepts:
    /// signed with the trusted key, for the Device's target and local
    /// protocol.
    pub fn package(&self, program: &[u8], version: SoftwareVersion) -> Package {
        app_package::build(
            program.to_vec(),
            AppInfo {
                version,
                target: DEVICE_TARGET.to_owned(),
                local_protocol: LOCAL_PROTOCOL_VERSION,
            },
            &self.key,
        )
    }

    /// Stops the Device daemon and starts it again on the same addresses and
    /// folder, as systemd does after it crashed (or after a reboot, as far as
    /// the Device daemon can tell); the Device app keeps running and
    /// reconnects. Returns once it has, if it is one that does.
    pub async fn restart(&mut self) {
        let running = self.daemon.take().unwrap();
        let (tray_address, app_address) = (running.tray_address, running.app_address);
        let links = self.supervisor.links.load(Ordering::SeqCst);
        running.stop().await;
        self.run_daemon(tray_address, app_address).await;
        if self.supervisor.reconnects() {
            self.supervisor.linked_after(links).await;
        }
    }

    /// Powers the Device off and on: the Device daemon stops, U-Boot picks
    /// the Slot ([`FakeBoot::reboot`], which this returns), and the Device
    /// app and the Device daemon start as systemd starts them at boot, on the
    /// same addresses and folders. Returns once the Device daemon's start has
    /// run (the boot decided) and the Device app has linked, if it is one
    /// that does.
    pub async fn reboot(&mut self) -> protocol::Slot {
        let links = self.supervisor.links.load(Ordering::SeqCst);
        let slot = self.reboot_unready().await;
        self.ready().await;
        if self.supervisor.reconnects() {
            self.supervisor.linked_after(links).await;
        }
        slot
    }

    /// [`reboot`](Self::reboot), returning as soon as the Device daemon
    /// serves: its start may still run (held, say, by
    /// [`FakeBoot::hold_env_reads`]). Wait for it with [`ready`](Self::ready).
    pub async fn reboot_unready(&mut self) -> protocol::Slot {
        self.power_off().await;
        self.power_on().await
    }

    /// The first half of [`reboot_unready`](Self::reboot_unready): the power
    /// goes, and the Device daemon and the Device app stop. Bring it back
    /// with [`power_on`](Self::power_on).
    pub async fn power_off(&mut self) {
        let running = self.daemon.take().unwrap();
        self.powered_off = Some((running.tray_address, running.app_address));
        running.stop().await;
        self.supervisor.stop();
    }

    /// The second half of [`reboot_unready`](Self::reboot_unready): U-Boot
    /// picks the Slot ([`FakeBoot::reboot`], which this returns), and the
    /// Device app and the Device daemon start, on the addresses they had.
    pub async fn power_on(&mut self) -> protocol::Slot {
        let (tray_address, app_address) = self.powered_off.take().unwrap();
        let slot = self.boot().reboot();
        self.supervisor.start();
        self.spawn_daemon(tray_address, app_address).await;
        slot
    }

    /// Whether the Device app started last links to the Device daemon again
    /// whenever its link ends, as [`reboot`](Self::reboot) waits for it to.
    pub fn app_reconnects(&self) -> bool {
        self.supervisor.reconnects()
    }

    /// Waits until the Device daemon's App and OS updates are ready: its
    /// start ran (a trial under way resumed, the boot decided).
    pub async fn ready(&self) {
        let (updates, os_updates) = self.handles.as_ref().unwrap();
        updates.opened().await;
        if let Some(os_updates) = os_updates {
            os_updates.opened().await;
        }
    }

    fn running(&self) -> &RunningDaemon {
        self.daemon.as_ref().unwrap()
    }

    /// Runs the Device daemon and waits until its App updates are ready
    /// (a trial under way resumed).
    async fn run_daemon(&mut self, tray_address: SocketAddr, app_address: SocketAddr) {
        self.spawn_daemon(tray_address, app_address).await;
        self.ready().await;
    }

    /// Runs the Device daemon.
    async fn spawn_daemon(&mut self, tray_address: SocketAddr, app_address: SocketAddr) {
        let config = AppUpdateConfig::new(
            self.app_dir.clone(),
            TrustedKeys::from_keys([self.key.verifying_key()]),
            self.supervisor.clone(),
        );
        let daemon = DeviceDaemon::bind_with(
            &DaemonConfig {
                tray_address,
                tray_interface: None,
                app_address,
            },
            Arc::new(LoggingBacklight),
        )
        .await
        .unwrap()
        .with_app_updates(config);
        let daemon = match &self.os {
            Some(os) => daemon.with_os_updates(os.config(&self.key)),
            None => daemon,
        };
        let updates = daemon.app_updates().unwrap();
        let os_updates = daemon.os_updates();
        let running = RunningDaemon::spawn(daemon);
        *self
            .supervisor
            .app_address
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(running.app_address);
        self.daemon = Some(running);
        self.handles = Some((updates, os_updates));
    }
}

impl Drop for AppUpdateDaemon {
    fn drop(&mut self) {
        self.supervisor.stop();
    }
}
