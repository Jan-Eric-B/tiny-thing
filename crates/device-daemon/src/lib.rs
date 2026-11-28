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
//! Device shows the time whenever it has been Connected since it started.
//!
//! Both sides send heartbeats; a Tray app connection that has been silent for
//! 3 seconds is ended, and the Device app is told whether the Device is
//! Connected.

mod app_link;
mod artwork_cache;
mod newest_connection;
mod tray_link;

use artwork_cache::ArtworkCache;
use protocol::{Aged, Artwork, ArtworkId, Clock, InputAction, NowPlaying, SoftwareVersion, Volume};
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, watch};
use tokio::time::Instant;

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

/// Where the Device daemon listens.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    /// For the Tray app: the Device's USB network interface, or loopback
    /// when the Device app runs as the Simulator.
    pub tray_address: SocketAddr,
    /// For the Device app: always a loopback address.
    pub app_address: SocketAddr,
}

/// A Device daemon whose sockets are bound but not yet serving.
#[derive(Debug)]
pub struct DeviceDaemon {
    tray_listener: TcpListener,
    app_listener: TcpListener,
}

impl DeviceDaemon {
    pub async fn bind(config: &DaemonConfig) -> io::Result<Self> {
        Ok(Self {
            tray_listener: TcpListener::bind(config.tray_address).await?,
            app_listener: TcpListener::bind(config.app_address).await?,
        })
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
    /// Now Playing, its Artwork, the Volume and the computer's Clock are kept
    /// and handed to every new Device app connection, Now Playing and the
    /// Clock moved on to the moment they are handed over. The Clock stays
    /// when the Tray app goes, so the Device keeps showing the time. The last [`ARTWORK_CACHE_LEN`] Artworks are
    /// kept across Tray app connections; the Tray app is asked only for
    /// Artwork not among them.
    /// Input actions are not kept: one that arrives while no Tray app is
    /// connected is dropped, so a later connection does not replay stale
    /// presses.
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
        };
        let app_view = state.subscribe();
        let (inputs, _) = broadcast::channel::<InputAction>(INPUT_QUEUE);
        tokio::join!(
            tray_link::serve(self.tray_listener, state, inputs.clone()),
            app_link::serve(self.app_listener, app_view, inputs),
        );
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
}

/// A view of [`State`] that follows its changes.
#[derive(Debug, Clone)]
struct StateView {
    now_playing: watch::Receiver<Option<Arrived<NowPlaying>>>,
    volume: watch::Receiver<Option<Volume>>,
    artwork: watch::Receiver<Option<ArtworkNews>>,
    sessions: watch::Receiver<usize>,
    clock: watch::Receiver<Option<Arrived<Clock>>>,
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
