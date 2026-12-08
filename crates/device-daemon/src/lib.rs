//! The Device daemon: listens for the Tray app (ADR-0003), runs the Handshake,
//! passes what the Tray app sends on to the Device app over a local socket,
//! and the Device app's input actions back to the Tray app.
//!
//! It keeps the latest state itself, so a Device app that starts or restarts
//! later is brought up to date at once (ADR-0004: the Device app may come and
//! go, the Device daemon stays). It also keeps the last few Artworks and asks
//! the Tray app only for Artwork it does not have.
//!
//! It keeps the computer's Clock too, also after the Tray app is gone, so the
//! Device shows the time whenever it has been Connected since it started, and
//! the settings that affect the Device (brightness, dimming, screen off), which
//! live in memory only: they are lost when the Device restarts, until the next
//! Connected. What the Device app reports about itself (its version) goes to
//! the Tray app as the Device status. The backlight the Device app decides
//! (ADR-0006) is applied through a [`BacklightOutput`], and guarded: when the
//! Device daemon starts and whenever the Device app link ends, the screen is
//! put back on at the brightness of the settings, so a Device app that fails
//! cannot leave the Device dark (ADR-0004).
//!
//! Its logs live in RAM ([`RamLog`], at most 8 MiB) and are handed to the Tray
//! app when it asks (Save diagnostics), together with the crash reports in a
//! crash folder; the Device app's log lines come in over the local socket.
//!
//! Both sides send heartbeats; a Tray app connection that has been silent for
//! 3 seconds is ended, and the Device app is told whether the Device is
//! Connected.
//!
//! Under systemd it tells its `Supervisor` when it serves (`READY=1`) and,
//! from its own loop, that it is alive (`WATCHDOG=1`), so that a Device
//! daemon that hangs is killed and started again (ticket 20).
//!
//! With [`AppUpdates`] it applies App updates: over the update channel, which
//! it always serves after a protocol version mismatch (ADR-0009), or in a
//! session. It installs a signed Device app package beside the current one,
//! switches to it, has systemd start it (ADR-0010) and rolls it back when it
//! fails its trial. Without them every App update is refused as unsupported.
//!
//! With [`OsUpdates`] it applies OS updates the same ways: it streams a signed
//! OS package into the inactive Slot, reads it back, switches Slots in U-Boot's
//! boot environment and reboots (ticket 14, ADR-0011). App and OS updates
//! refuse each other as busy. Without them every OS update is refused as
//! unsupported.

mod app_link;
pub mod app_update;
mod artwork_cache;
mod backlight;
mod logs;
mod newest_connection;
pub mod os_update;
mod persisted;
mod ram_log;
mod subprocess;
mod tray_link;
mod update_kinds;
mod update_receiver;

pub use app_update::{
    AppDir, AppSupervisor, AppUpdateConfig, AppUpdates, FIRST_RETRY_WAIT, NoSupervisor,
    SystemdSupervisor,
};
pub use backlight::{BacklightOutput, LoggingBacklight, SysfsBacklight};
pub use os_update::{
    HistoryFolder, HistoryStorage, NoRebooter, OsUpdateConfig, OsUpdates, Rebooter, SlotDevices,
    SystemdRebooter,
};
pub use ram_log::{Chunks, RamLog};

use app_update::AppHealth;
use artwork_cache::ArtworkCache;
use backlight::BacklightSafety;
use device_crash::CrashDir;
use device_watchdog::Supervisor;
use logs::Logs;
use protocol::{
    Aged, Artwork, ArtworkId, Clock, DeviceSettings, DeviceStatus, InputAction, NowPlaying,
    SoftwareVersion, Volume,
};
use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::net::{TcpListener, TcpSocket};
use tokio::sync::{broadcast, watch};
use tokio::time::{Instant, MissedTickBehavior};

/// How many input actions may wait for the Tray app link before the oldest
/// are dropped. Far more than anyone presses while one message goes out.
const INPUT_QUEUE: usize = 32;

/// How many Artworks the Device daemon keeps. An Artwork takes at most about
/// 2 MB (a Backdrop of the screen's size and an Artwork of the Artwork box's
/// size, as badly compressed as QOI gets; real covers take a few hundred
/// kilobytes), so these and the one shown take at most about 10 MB.
pub const ARTWORK_CACHE_LEN: usize = 4;

/// How long the Device app is not told that the Device is no longer
/// Connected. A Tray app connection that replaces the one before ends that
/// one as soon as it is accepted, and counts only once its own Handshake is
/// done, so for that moment no connection counts; when Connected comes back
/// within this time, the Device app never hears of the gap and its "not
/// connected" hint does not flicker. Short enough that a real loss still
/// shows on the Device promptly.
pub const NOT_CONNECTED_HOLD: Duration = Duration::from_millis(500);

/// The version of this Device daemon, stated in the Handshake.
pub const DEVICE_DAEMON_VERSION: SoftwareVersion = SoftwareVersion::from_parts(
    env!("CARGO_PKG_VERSION_MAJOR"),
    env!("CARGO_PKG_VERSION_MINOR"),
    env!("CARGO_PKG_VERSION_PATCH"),
);

/// The runtime the Device daemon runs on: one thread. A task stuck anywhere
/// then stops the whole loop, the systemd heartbeat included, so the
/// watchdog sees every hang (ticket 20). Blocking work must go to
/// `spawn_blocking`, or the heartbeat stops with it. The work is small
/// enough for one thread.
pub fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

/// Where the Device daemon listens.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    /// For the Tray app: the Device's USB network interface, or loopback
    /// when the Device app runs as the Simulator.
    pub tray_address: SocketAddr,
    /// When set, the Tray app listener accepts only what arrives over this
    /// network interface (`SO_BINDTODEVICE`), so that nothing on another
    /// interface can reach the Device daemon (ADR-0003). Linux only: binding
    /// fails with [`io::ErrorKind::Unsupported`] elsewhere. `None` listens on
    /// `tray_address` whatever it arrives on.
    pub tray_interface: Option<String>,
    /// For the Device app: always a loopback address.
    pub app_address: SocketAddr,
}

/// Binds the listener for the Tray app, to the network interface of `config`
/// when it names one.
fn bind_tray_listener(config: &DaemonConfig) -> io::Result<TcpListener> {
    let address = config.tray_address;
    let socket = if address.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    if let Some(interface) = &config.tray_interface {
        bind_to_interface(&socket, interface)?;
    }
    // What `TcpListener::bind` does: a restart does not wait for the old
    // connections to time out. Not on Windows, where it lets others share
    // the port.
    #[cfg(unix)]
    socket.set_reuseaddr(true)?;
    socket.bind(address)?;
    // The backlog `TcpListener::bind` uses.
    socket.listen(1024)
}

#[cfg(any(target_os = "android", target_os = "fuchsia", target_os = "linux"))]
fn bind_to_interface(socket: &TcpSocket, interface: &str) -> io::Result<()> {
    socket.bind_device(Some(interface.as_bytes()))
}

#[cfg(not(any(target_os = "android", target_os = "fuchsia", target_os = "linux")))]
fn bind_to_interface(_socket: &TcpSocket, _interface: &str) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "listening on one network interface needs Linux",
    ))
}

/// A Device daemon whose sockets are bound but not yet serving.
pub struct DeviceDaemon {
    tray_listener: TcpListener,
    app_listener: TcpListener,
    backlight: Arc<dyn BacklightOutput>,
    logs: Logs,
    supervisor: Supervisor,
    status: watch::Sender<DeviceStatus>,
    app_updates: Option<(AppUpdates, app_update::Runner)>,
    os_updates: Option<(OsUpdates, os_update::Runner)>,
    /// Which kind of Device update is under way, shared by both kinds.
    under_way: update_kinds::UnderWay,
}

impl fmt::Debug for DeviceDaemon {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceDaemon")
            .field("tray_listener", &self.tray_listener)
            .field("app_listener", &self.app_listener)
            .finish_non_exhaustive()
    }
}

impl DeviceDaemon {
    /// Binds the sockets of `config`, with a backlight that only logs
    /// ([`LoggingBacklight`]).
    pub async fn bind(config: &DaemonConfig) -> io::Result<Self> {
        Self::bind_with(config, Arc::new(LoggingBacklight)).await
    }

    /// Binds the sockets of `config`, with the backlight applied to
    /// `backlight`.
    pub async fn bind_with(
        config: &DaemonConfig,
        backlight: Arc<dyn BacklightOutput>,
    ) -> io::Result<Self> {
        Ok(Self {
            tray_listener: bind_tray_listener(config)?,
            app_listener: TcpListener::bind(config.app_address).await?,
            backlight,
            logs: Logs::default(),
            supervisor: Supervisor::none(),
            status: watch::Sender::new(DeviceStatus::default()),
            app_updates: None,
            os_updates: None,
            under_way: update_kinds::UnderWay::default(),
        })
    }

    /// Applies App updates as `config` says. Their folder is got ready once
    /// this runs, off the Device daemon's thread, while the Tray app is
    /// served already (ADR-0004); until then a Begin is refused as busy (the
    /// Tray app sends it again later) and the Device status names no
    /// installed Device app ([`AppUpdates::opened`]). A folder that cannot
    /// be used refuses every App update as unsupported, as does a Device
    /// daemon without this.
    #[must_use]
    pub fn with_app_updates(mut self, config: AppUpdateConfig) -> Self {
        self.app_updates = Some(AppUpdates::new(
            config,
            self.status.clone(),
            self.under_way.clone(),
        ));
        self
    }

    /// Applies OS updates as `config` says. They get ready once this runs,
    /// off the Device daemon's thread (ADR-0004), deciding the boot (a trial
    /// to Confirm, a reboot still due): until then a BeginOs, and an App
    /// update's Begin, is refused as busy (the Tray app sends it again
    /// later), and the Device status names no OS ([`OsUpdates::opened`]). A
    /// Slot that cannot be told refuses every OS update as unsupported, as
    /// does a Device daemon without this.
    #[must_use]
    pub fn with_os_updates(mut self, config: OsUpdateConfig) -> Self {
        self.os_updates = Some(OsUpdates::new(
            config,
            self.status.clone(),
            self.under_way.clone(),
        ));
        self
    }

    /// The OS updates this applies, if any.
    #[must_use]
    pub fn os_updates(&self) -> Option<OsUpdates> {
        self.os_updates.as_ref().map(|(updates, _)| updates.clone())
    }

    /// The App updates this applies, if any.
    #[must_use]
    pub fn app_updates(&self) -> Option<AppUpdates> {
        self.app_updates
            .as_ref()
            .map(|(updates, _)| updates.clone())
    }

    /// Answers a Tray app's request for the Device's logs with what is in
    /// `ram` (fill it with [`RamLog::layer`]; the Device app's lines are
    /// added to it) and the crash reports in `crashes`, if there is a crash
    /// folder.
    #[must_use]
    pub fn with_logs(mut self, ram: RamLog, crashes: Option<CrashDir>) -> Self {
        self.logs = Logs::new(ram, crashes);
        self
    }

    /// Tells `supervisor` once the Device daemon serves, and sends it a
    /// heartbeat as often as it asks for one while the Device daemon's loop
    /// runs. Without this nothing is told (`Supervisor::none`).
    ///
    /// The heartbeat is one more future on the loop that does the work, so
    /// it stops when that loop is stuck; that is the point. On [`runtime`]
    /// (one thread) that covers every connection's task too.
    #[must_use]
    pub fn with_supervisor(mut self, supervisor: Supervisor) -> Self {
        self.supervisor = supervisor;
        self
    }

    /// The address the Tray app connects to.
    pub fn tray_address(&self) -> io::Result<SocketAddr> {
        self.tray_listener.local_addr()
    }

    /// The address the Device app connects to.
    pub fn app_address(&self) -> io::Result<SocketAddr> {
        self.app_listener.local_addr()
    }

    /// Serves the Tray app and the Device app. Runs until the task is dropped:
    /// failed connections are logged, and a new connection from either
    /// replaces the one before it.
    ///
    /// Now Playing, its Artwork, the Volume, the computer's Clock and the
    /// settings are kept and handed to every new Device app connection, Now
    /// Playing and the Clock moved on to the moment they are handed over. The
    /// Clock and the settings stay when the Tray app goes, so the Device keeps
    /// showing the time and keeps its brightness rules. The last
    /// [`ARTWORK_CACHE_LEN`] Artworks are kept across Tray app connections;
    /// the Tray app is asked only for Artwork not among them. What the Device
    /// app reported about itself is kept too and goes to every Tray app
    /// connection as the Device status.
    /// Input actions are not kept: one that arrives while no Tray app is
    /// connected is dropped, so a later connection does not replay stale
    /// presses.
    ///
    /// The backlight the Device app chooses is applied as it comes. The screen
    /// is turned on at the brightness of the settings when this starts and
    /// whenever a Device app connection ends (also when a new one replaces it),
    /// so a Device app that fails cannot leave it dark.
    ///
    /// Every Device app connection is told at once whether the Device is
    /// Connected, then on every change; that it is no longer Connected only
    /// once that has lasted [`NOT_CONNECTED_HOLD`].
    pub async fn run(self) {
        let state = State {
            now_playing: watch::Sender::new(None),
            volume: watch::Sender::new(None),
            artwork: watch::Sender::new(None),
            artworks: Arc::default(),
            sessions: watch::Sender::new(0),
            clock: watch::Sender::new(None),
            settings: watch::Sender::new(None),
            app_updates: self.app_updates.as_ref().map_or_else(
                || AppUpdates::unavailable(self.status.clone(), self.under_way.clone()),
                |(updates, _)| updates.clone(),
            ),
            os_updates: self.os_updates.as_ref().map(|(updates, _)| updates.clone()),
            status: self.status,
            logs: self.logs,
            health: AppHealth::default(),
        };
        let app_updates = {
            let health = state.health.clone();
            let events = health.subscribe();
            let runner = self.app_updates.map(|(_, runner)| runner);
            async move {
                if let Some(runner) = runner {
                    runner.run(health, events).await;
                }
            }
        };
        let os_updates = {
            // Followed before anything at start can restart the Device app
            // (App updates getting ready): an OS update's Confirm takes the
            // link open now unless the restart stopped it.
            let (current, events) = state.health.follow();
            let start = os_update::Start {
                current,
                events,
                app_updates: state.app_updates.clone(),
            };
            let runner = self.os_updates.map(|(_, runner)| runner);
            async move {
                if let Some(runner) = runner {
                    runner.run(start).await;
                }
            }
        };
        let (inputs, _) = broadcast::channel::<InputAction>(INPUT_QUEUE);
        // Until a Device app says otherwise the screen is on.
        let backlight = BacklightSafety::new(self.backlight, state.settings.subscribe());
        backlight.restore();
        // Both sockets are bound: from here on both apps can connect.
        self.supervisor.ready();
        tokio::join!(
            tray_link::serve(self.tray_listener, state.clone(), inputs.clone()),
            app_link::serve(self.app_listener, state, inputs, backlight),
            heartbeats(&self.supervisor),
            app_updates,
            os_updates,
        );
    }
}

/// Sends `supervisor` a heartbeat as often as it asks for one, for as long as
/// the loop this future runs on gets round to it; returns at once when no
/// heartbeat is due.
async fn heartbeats(supervisor: &Supervisor) {
    let Some(every) = supervisor.heartbeat_every() else {
        return;
    };
    let mut due = tokio::time::interval(every);
    // After a stall, beat once and go on from there; never a burst that
    // would make up for the silence.
    due.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        due.tick().await;
        supervisor.heartbeat();
    }
}

/// The latest state the Tray app reported, kept for the Device app.
#[derive(Debug, Clone)]
struct State {
    now_playing: watch::Sender<Option<Arrived<NowPlaying>>>,
    volume: watch::Sender<Option<Volume>>,
    /// The Artwork of Now Playing once it is here, or word that it cannot
    /// be had; may still be about an earlier Now Playing, which the Device
    /// app ignores.
    artwork: watch::Sender<Option<ArtworkNews>>,
    artworks: Arc<Mutex<ArtworkCache>>,
    /// How many Tray app connections have completed the Handshake and not
    /// ended yet ([`ConnectedGuard`]); the Device is Connected while there is
    /// one. A new connection ends the one before when it is accepted, so the
    /// count can drop to none for the moment of its Handshake; the Device app
    /// is told only of a drop that lasts [`NOT_CONNECTED_HOLD`].
    sessions: watch::Sender<usize>,
    /// The computer's Clock as the Tray app last sent it; `None` until a Tray
    /// app has, and never `None` again after that.
    clock: watch::Sender<Option<Arrived<Clock>>>,
    /// The settings as the Tray app last sent them; `None` until a Tray app
    /// has, and never `None` again after that. In memory only.
    settings: watch::Sender<Option<DeviceSettings>>,
    /// What the Device daemon knows about the Device beyond its own version:
    /// the Device app's version once one has reported it, and the App update
    /// fields [`AppUpdates`] keeps. The OS version and the Slot stay unknown
    /// until ticket 14.
    status: watch::Sender<DeviceStatus>,
    /// The Device's logs, for the Tray app to ask for.
    logs: Logs,
    /// The Device app's links on the local socket, for App update trials.
    health: AppHealth,
    /// App updates; every one is refused as unsupported when this Device
    /// daemon does not apply them.
    app_updates: AppUpdates,
    /// OS updates; every one is refused as unsupported without them.
    os_updates: Option<OsUpdates>,
}

/// A view of [`State`] that follows its changes.
#[derive(Debug, Clone)]
struct StateView {
    now_playing: watch::Receiver<Option<Arrived<NowPlaying>>>,
    volume: watch::Receiver<Option<Volume>>,
    artwork: watch::Receiver<Option<ArtworkNews>>,
    sessions: watch::Receiver<usize>,
    clock: watch::Receiver<Option<Arrived<Clock>>>,
    settings: watch::Receiver<Option<DeviceSettings>>,
}

/// What the Tray app reported (Now Playing or the computer's Clock), and
/// when it arrived.
#[derive(Debug, Clone)]
struct Arrived<T> {
    reported: T,
    at: Instant,
}

impl<T: Aged + Clone> Arrived<T> {
    fn new(reported: T) -> Self {
        Self {
            reported,
            at: Instant::now(),
        }
    }

    /// What was reported as it is now, moved on since it arrived: a Device
    /// app that starts later gets the position playback has got to since,
    /// and the time it is now, not the ones that arrived.
    fn now(&self) -> T {
        self.reported.clone().aged(self.at.elapsed())
    }
}

/// A Tray app connection that has completed the Handshake, counted in
/// [`State::sessions`] until it is dropped, also when its task is aborted.
#[derive(Debug)]
struct ConnectedGuard {
    sessions: watch::Sender<usize>,
}

impl Drop for ConnectedGuard {
    fn drop(&mut self) {
        self.sessions
            .send_modify(|sessions| *sessions = sessions.saturating_sub(1));
    }
}

/// What the Device daemon knows about the Artwork of Now Playing.
#[derive(Debug, Clone)]
enum ArtworkNews {
    Here(Artwork),
    /// The Tray app cannot make it.
    Unavailable(ArtworkId),
}

impl ArtworkNews {
    fn id(&self) -> ArtworkId {
        match self {
            Self::Here(artwork) => artwork.id(),
            Self::Unavailable(id) => *id,
        }
    }

    fn is_here(&self) -> bool {
        matches!(self, Self::Here(_))
    }
}

impl State {
    fn subscribe(&self) -> StateView {
        StateView {
            now_playing: self.now_playing.subscribe(),
            volume: self.volume.subscribe(),
            artwork: self.artwork.subscribe(),
            sessions: self.sessions.subscribe(),
            clock: self.clock.subscribe(),
            settings: self.settings.subscribe(),
        }
    }

    /// A Tray app connection has completed the Handshake: the Device is
    /// Connected until the returned guard is dropped.
    fn connected(&self) -> ConnectedGuard {
        self.sessions.send_modify(|sessions| *sessions += 1);
        ConnectedGuard {
            sessions: self.sessions.clone(),
        }
    }

    fn artworks(&self) -> MutexGuard<'_, ArtworkCache> {
        // The cache stays consistent even if a holder panicked.
        self.artworks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Hands `news` to the Device app, unless it has it already.
    fn tell(&self, news: ArtworkNews) {
        self.artwork.send_if_modified(|told| {
            let known = told
                .as_ref()
                .is_some_and(|told| told.id() == news.id() && told.is_here() == news.is_here());
            if known {
                return false;
            }
            *told = Some(news);
            true
        });
    }
}
