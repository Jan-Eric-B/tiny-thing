//! The connection to the Device: No link, Link or Connected, and back again
//! by itself after every drop.

use crate::app_update::{AppUpdateProgress, AppUpdates, BundledApp};
use crate::clock::ComputerClock;
use crate::device_logs::{LogRequester, LogSlot};
use crate::link::{Link, LinkWatcher};
use crate::media::MediaSource;
use crate::os_update::{BundledOs, OsUpdateProgress, OsUpdates};
use crate::session::Opened;
use crate::update_run::DeviceUpdates;
use crate::volume::VolumeControl;
use crate::{DeviceInfo, Session};
use protocol::{DeviceSettings, ProtocolVersion, SoftwareVersion};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::sync::watch;

/// How long to wait after each attempt before the next one, while in Link:
/// after a failed attempt, and after a session that ended. So a Device
/// daemon that ends every session at once (another Tray app replacing this
/// one, say) is tried once a second, not at network speed.
///
/// An attempt itself takes up to [`CONNECT_TIMEOUT`](crate::CONNECT_TIMEOUT)
/// for the TCP connect, so attempts to a Device that does not answer start
/// every 1 to 2 seconds. A Device that accepts the connection but never
/// answers the Handshake holds an attempt for up to
/// [`HANDSHAKE_TIMEOUT`](protocol::HANDSHAKE_TIMEOUT) instead.
pub const RETRY_DELAY: Duration = Duration::from_secs(1);

/// The state of the connection to the Device, as the tray icon shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectionState {
    /// The computer sees no USB network to the Device; nothing is tried
    /// until it appears.
    NoLink,
    /// The USB network to the Device is up, but no session runs over it,
    /// for the reason given.
    Link(LinkReason),
    /// A session with the Device daemon runs: the Handshake has completed and
    /// heartbeats flow.
    Connected,
}

/// Why no session runs while the USB network to the Device is up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinkReason {
    /// The Tray core tries to start one every 1 to 2 seconds.
    Attempting,
    /// The Device daemon speaks another protocol version, so the connection
    /// carries only the update channel (ADR-0009): it can take an App update,
    /// but shows nothing. It stays open as long as the Device daemon answers.
    UpdateChannel {
        device_protocol: ProtocolVersion,
        device_version: SoftwareVersion,
    },
}

/// Keeps a session with the Device daemon at one address whenever the
/// Device's USB network is there.
#[derive(Debug)]
pub struct Connection {
    device: SocketAddr,
    state: watch::Sender<ConnectionState>,
    settings: watch::Sender<DeviceSettings>,
    device_info: watch::Sender<Option<DeviceInfo>>,
    /// Where the running session takes requests for the Device's logs.
    logs: LogSlot,
    updates: DeviceUpdates,
}

impl Connection {
    /// A connection to the Device daemon at `device`, in No link until it
    /// runs, that sends `settings` (as loaded from the
    /// [`SettingsFile`](crate::settings::SettingsFile), or the defaults) to
    /// the Device.
    pub fn new(device: SocketAddr, settings: DeviceSettings) -> Self {
        Self {
            device,
            state: watch::Sender::new(ConnectionState::NoLink),
            settings: watch::Sender::new(settings),
            device_info: watch::Sender::new(None),
            logs: LogSlot::default(),
            updates: DeviceUpdates::default(),
        }
    }

    /// This connection, sending `bundled` to the Device whenever the Device
    /// app it runs differs (an App update). Without it, no App update is
    /// sent.
    #[must_use]
    pub fn with_device_app(mut self, bundled: BundledApp) -> Self {
        self.updates.app = AppUpdates::new(Some(bundled));
        self
    }

    /// This connection, sending `bundled` to the Device when the TinyThing
    /// OS it runs is older (or, for a package named explicitly, the same
    /// version with another hash) and nothing plays (an OS update). Without
    /// it, no OS update is sent.
    #[must_use]
    pub fn with_os(mut self, bundled: BundledOs) -> Self {
        self.updates.os = OsUpdates::new(Some(bundled));
        self
    }

    /// How far the OS update has got, as it changes: from what this
    /// connection sends and from what the Device reports, also across the
    /// Device's reboot into the new TinyThing OS. Idle while there is nothing
    /// to show.
    pub fn os_update(&self) -> watch::Receiver<OsUpdateProgress> {
        self.updates.os.progress()
    }

    /// How far the App update has got, as it changes: from what this
    /// connection sends and from what the Device reports. Idle while there is
    /// nothing to show.
    pub fn app_update(&self) -> watch::Receiver<AppUpdateProgress> {
        self.updates.app.progress()
    }

    /// The address of the Device daemon.
    pub fn device(&self) -> SocketAddr {
        self.device
    }

    /// The state as it changes.
    pub fn state(&self) -> watch::Receiver<ConnectionState> {
        self.state.subscribe()
    }

    /// What is known about the Device as it changes: `None` while no session
    /// runs (No link, Link, and the moment after a session ended), and
    /// `Some` from the Handshake on, filled in as the Device daemon reports
    /// more (the Device app's version may come later than the Handshake).
    pub fn device_info(&self) -> watch::Receiver<Option<DeviceInfo>> {
        self.device_info.subscribe()
    }

    /// A handle for asking the Device for its logs, for Save diagnostics: take
    /// it before the connection is moved into the task that runs it. It asks
    /// the session that runs when it is used.
    pub fn log_requester(&self) -> LogRequester {
        LogRequester::new(self.logs.clone())
    }

    /// The settings sent to the Device: change them with `send_replace` (or
    /// `send_modify`) and every session that runs, now or later, sends the
    /// new ones to the Device, now and after every Handshake. The sender is
    /// a handle to the one the connection holds, so take it before the
    /// connection is moved into the task that runs it. Saving the settings
    /// is up to the caller ([`SettingsFile`](crate::settings::SettingsFile)).
    pub fn device_settings(&self) -> watch::Sender<DeviceSettings> {
        self.settings.clone()
    }

    /// Connects whenever `link` reports the Device's USB network, and runs a
    /// session that forwards `media`, `volume`, `clock` and the
    /// [settings](Self::device_settings) to the Device until it ends; then
    /// connects again. Never returns: the caller drops it to stop.
    ///
    /// No link: waits for the link without trying anything. Link: tries to
    /// start a session at once (also the moment the link appears). Connected:
    /// runs the session until the connection is lost, the Device daemon is
    /// silent for 3 seconds, or the link goes. Each attempt, failed or ended,
    /// is followed by [`RETRY_DELAY`] in Link before the next; the link going
    /// ends an attempt, a session or the delay at once. No state waits for
    /// the user.
    ///
    /// A Device daemon at another protocol version that has the update
    /// channel keeps the connection in Link ([`LinkReason::UpdateChannel`])
    /// for as long as it answers, instead of being tried again and again. In
    /// a session and over the update channel alike, the
    /// [bundled Device app](Self::with_device_app) goes out once per
    /// connection when the Device's status calls for it, right after
    /// connecting, even while music plays ([`app_update`](Self::app_update)).
    ///
    /// A `media` source that stops ends each session it is part of, so the
    /// caller watches for that itself; this keeps going regardless.
    pub async fn run<L, M, V, C>(&self, link: &L, media: &M, volume: &V, clock: &C) -> Infallible
    where
        L: LinkWatcher,
        M: MediaSource,
        V: VolumeControl,
        C: ComputerClock,
    {
        match self.updates.app.bundled() {
            Some(bundled) => {
                let identity = bundled.identity();
                tracing::info!(version = %identity.version, sha256 = %identity.sha256, "Device app package bundled");
            }
            None => tracing::info!("no Device app package bundled: no App updates"),
        }
        match self.updates.os.bundled() {
            Some(bundled) => {
                let identity = bundled.identity();
                tracing::info!(version = %identity.version, sha256 = %identity.sha256, origin = ?bundled.origin(), path = %bundled.path().display(), "TinyThing OS package offered");
            }
            None => tracing::info!("no TinyThing OS package offered: no OS updates"),
        }
        let mut link = link.link();
        let mut failures = 0_u32;
        loop {
            if *link.borrow_and_update() == Link::Absent {
                self.enter(ConnectionState::NoLink);
                becomes(&mut link, Link::Present).await;
            }
            self.enter(ConnectionState::Link(LinkReason::Attempting));
            tokio::select! {
                () = self.attempt(media, volume, clock, &mut failures) => {}
                () = becomes(&mut link, Link::Absent) => {
                    tracing::info!("the Device's USB network is gone");
                }
            }
        }
    }

    /// One attempt: connects and runs a session until it ends, then waits
    /// [`RETRY_DELAY`] in Link.
    async fn attempt<M, V, C>(&self, media: &M, volume: &V, clock: &C, failures: &mut u32)
    where
        M: MediaSource,
        V: VolumeControl,
        C: ComputerClock,
    {
        match Session::open(self.device, self.device_info.clone()).await {
            Ok(Opened::UpdateChannel(channel)) => {
                *failures = 0;
                let peer = channel.peer();
                self.enter(ConnectionState::Link(LinkReason::UpdateChannel {
                    device_protocol: peer.protocol_version,
                    device_version: peer.software_version,
                }));
                let error = channel.run(&self.updates, media.now_playing()).await;
                tracing::info!(%error, "the update channel with the Device daemon ended");
                self.enter(ConnectionState::Link(LinkReason::Attempting));
            }
            Ok(Opened::Session(session)) => {
                *failures = 0;
                self.enter(ConnectionState::Connected);
                let settings = self.settings.subscribe();
                // Requests for the Device's logs go to this session until it
                // ends.
                let _asking = self.logs.offer(session.logs());
                let ended = session
                    .with_updates(self.updates.clone())
                    .run(media, volume, clock, settings)
                    .await;
                match ended {
                    Ok(()) => tracing::info!("Now Playing stopped; session ended"),
                    Err(error) => {
                        tracing::info!(%error, "the session with the Device daemon ended");
                    }
                }
                self.device_info.send_replace(None);
                self.enter(ConnectionState::Link(LinkReason::Attempting));
            }
            Err(error) => {
                *failures = failures.saturating_add(1);
                // The first failure in a row says why; the retries that
                // follow every second or two log at debug only.
                if *failures == 1 {
                    tracing::info!(device = %self.device, %error, "cannot start a session with the Device daemon; trying again");
                } else {
                    tracing::debug!(device = %self.device, %error, failures = *failures, "cannot start a session with the Device daemon");
                }
            }
        }
        tokio::time::sleep(RETRY_DELAY).await;
    }

    fn enter(&self, next: ConnectionState) {
        self.state.send_if_modified(|state| {
            if *state == next {
                return false;
            }
            tracing::info!(state = ?next, "connection to the Device");
            *state = next;
            true
        });
    }
}

/// Finishes once the link is `wanted`, at once if it is already. A watcher
/// that broke its contract and closed the channel keeps its last word: if
/// that is not `wanted`, this never finishes, so a closed channel neither
/// drops a running session nor starts attempts while the link is absent.
async fn becomes(link: &mut watch::Receiver<Link>, wanted: Link) {
    if link.wait_for(|link| *link == wanted).await.is_err() {
        std::future::pending::<()>().await;
    }
}
