//! One TinyThing session between the Tray app and the Device daemon: from the
//! Handshake until either side closes the connection.

use crate::DeviceInfo;
use crate::TRAY_APP_VERSION;
use crate::artwork;
use crate::artwork_supply::ArtworkSupply;
use crate::clock::{ComputerClock, HourCycle, LocalTime};
use crate::device_logs::{AwaitingLogs, LogRequests, SessionLogs};
use crate::media::{ControlError, MediaSource, NowPlaying, TransportControl};
use crate::update_channel::UpdateChannel;
use crate::update_run::{DeviceUpdates, UpdateRun};
use crate::volume::{Step, Volume, VolumeControl, VolumeError};
use protocol::{
    ArtworkId, DateText, DeviceMessage, DeviceSettings, Exchanged, FrameError, Handshake,
    HandshakeError, InputAction, MAX_DATE_TEXT, MAX_DATES, MessageReader, MessageWriter,
    PROTOCOL_VERSION, SILENT_INTERVALS, Silence, TrayMessage,
};
use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::{Instant, MissedTickBehavior};

/// How many Volume steps from the Device may wait while one is carried out.
/// Setting the Volume takes milliseconds, so this only fills up when the
/// operating system hangs; the steps beyond it are dropped.
const VOLUME_QUEUE: usize = 16;

/// How many requests for Artwork from the Device may wait while one is
/// answered. The Device asks at most once per Now Playing; requests beyond
/// this are dropped.
const ARTWORK_REQUEST_QUEUE: usize = 4;

/// How long nothing playing is held back after something played. Some
/// players clear the title or close their Media session for a moment during
/// a song change; when the next title follows within this time, the Device
/// never shows the gap (the Clock, which shows at once for nothing playing).
/// Short enough that closing a player still shows on the Device promptly.
pub const NOTHING_PLAYING_HOLD: Duration = Duration::from_millis(500);

/// How far a reported position may be from where the Device has moved it on
/// by itself before it is sent again. Players report rounded positions, and
/// some report every few seconds while playing; within this the Device
/// already shows the right second.
const POSITION_TOLERANCE: Duration = Duration::from_secs(1);

/// How often the computer's clock is looked at for a change the Device would
/// not follow by itself: a change of time zone, daylight saving time, 12/24 h
/// setting or date text, a new day, or the clock set. So such a change shows
/// on the Device within a second.
const CLOCK_CHECK: Duration = Duration::from_secs(1);

/// How far the computer's wall time may be from where the Device has moved
/// it on by itself before it is sent again. The two drift apart by far less
/// in a day; this catches the computer's clock being set.
const CLOCK_TOLERANCE: Duration = Duration::from_secs(1);

/// How many days' dates a Clock carries: today and the six after it, so a
/// Device on its own keeps turning the date for a week.
const DATE_DAYS: i32 = 7;

// A Clock carries at most `MAX_DATES` dates, which caps `DATE_DAYS`.
const _: () = assert!(DATE_DAYS.unsigned_abs() as usize <= MAX_DATES);

/// How long opening the TCP connection to the Device daemon may take. Over
/// the USB network it takes a millisecond; a Device that is there but does
/// not answer (still booting, say) would otherwise hold an attempt for as
/// long as the operating system keeps trying, about 20 seconds on Windows.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);

/// Why no session could be started.
#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("cannot reach the Device daemon: {0}")]
    Io(#[from] io::Error),
    #[error("the Device daemon did not accept the connection within {CONNECT_TIMEOUT:?}")]
    TimedOut,
    #[error("Handshake with the Device daemon failed: {0}")]
    Handshake(#[from] HandshakeError),
}

/// Why a running session ended.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// The connection to the Device daemon is gone. Whether a lost connection
    /// shows up as a clean close, a reset or a broken pipe depends on the
    /// operating system and on timing (Windows resets a connection where
    /// Linux often closes it), so all of them end up here.
    #[error("the connection to the Device daemon is gone")]
    DeviceGone,
    /// The connection still looks open, but the Device daemon has sent
    /// nothing, not even a heartbeat, for [`SILENT_INTERVALS`] heartbeat
    /// intervals: it hangs, or is behind a USB network that is gone.
    #[error("the Device daemon has been silent for {SILENT_INTERVALS} heartbeat intervals")]
    Silent,
    /// The connection is still there, but a message could not be sent or the
    /// Device daemon sent one that cannot be read.
    #[error(transparent)]
    Frame(FrameError),
}

impl From<FrameError> for SessionError {
    fn from(error: FrameError) -> Self {
        match error {
            FrameError::Truncated => Self::DeviceGone,
            FrameError::Io(io_error) if is_connection_lost(&io_error) => Self::DeviceGone,
            other => Self::Frame(other),
        }
    }
}

fn is_connection_lost(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::UnexpectedEof
    )
}

/// What a completed Handshake opened.
#[derive(Debug)]
pub(crate) enum Opened {
    /// The protocol versions match.
    Session(Session),
    /// The protocol versions differ, and both sides have the update channel.
    UpdateChannel(UpdateChannel),
}

/// A connection to the Device daemon whose Handshake has completed.
#[derive(Debug)]
pub struct Session {
    device_handshake: Handshake,
    device_info: watch::Sender<Option<DeviceInfo>>,
    log_requests: LogRequests,
    updates: DeviceUpdates,
    reader: MessageReader<OwnedReadHalf, DeviceMessage>,
    writer: MessageWriter<OwnedWriteHalf, TrayMessage>,
}

impl Session {
    /// Connects to the Device daemon at `device` and runs the Handshake.
    ///
    /// A protocol version mismatch is reported as
    /// [`HandshakeError::ProtocolMismatch`], a Device daemon that does not
    /// answer the Handshake in time as [`HandshakeError::TimedOut`], and one
    /// that does not accept the connection within [`CONNECT_TIMEOUT`] as
    /// [`ConnectError::TimedOut`].
    pub async fn connect(device: SocketAddr) -> Result<Self, ConnectError> {
        Self::connect_publishing(device, watch::Sender::new(None)).await
    }

    /// Like [`connect`](Self::connect), publishing what is known about the
    /// Device to `device_info` instead of to a channel of the session's own:
    /// `Some` from the Handshake on, then as the Device daemon reports more.
    /// Nothing is published when no session starts; clearing it after the
    /// session has ended is up to the caller.
    ///
    /// A Device daemon at another protocol version is reported as
    /// [`HandshakeError::ProtocolMismatch`] even when it has the update
    /// channel; only a [`Connection`](crate::Connection) goes on over it.
    pub async fn connect_publishing(
        device: SocketAddr,
        device_info: watch::Sender<Option<DeviceInfo>>,
    ) -> Result<Self, ConnectError> {
        match Self::open(device, device_info).await? {
            Opened::Session(session) => Ok(session),
            Opened::UpdateChannel(channel) => Err(HandshakeError::ProtocolMismatch {
                ours: PROTOCOL_VERSION,
                theirs: channel.peer().protocol_version,
            }
            .into()),
        }
    }

    /// Connects to the Device daemon at `device` and runs the Handshake, which
    /// opens a session (publishing to `device_info` as
    /// [`connect_publishing`](Self::connect_publishing)) or, after a protocol
    /// version mismatch, the update channel.
    pub(crate) async fn open(
        device: SocketAddr,
        device_info: watch::Sender<Option<DeviceInfo>>,
    ) -> Result<Opened, ConnectError> {
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(device))
            .await
            .map_err(|_| ConnectError::TimedOut)??;
        let (read, write) = stream.into_split();
        let mut reader = MessageReader::new(read);
        let mut writer = MessageWriter::new(write);
        let device_handshake = match Handshake::current(TRAY_APP_VERSION)
            .exchange(&mut reader, &mut writer)
            .await?
        {
            Exchanged::Session(handshake) => handshake,
            Exchanged::UpdateChannel(peer) => {
                tracing::info!(
                    %device,
                    device_protocol = %peer.protocol_version,
                    device_version = %peer.software_version,
                    "the Device daemon speaks another protocol version; going on over the update channel"
                );
                return Ok(Opened::UpdateChannel(UpdateChannel::new(
                    peer,
                    reader.retype(),
                    writer.retype(),
                )));
            }
        };
        tracing::info!(
            %device,
            device_version = %device_handshake.software_version,
            "Handshake with the Device daemon complete"
        );
        device_info.send_replace(Some(DeviceInfo::from_handshake(&device_handshake)));
        Ok(Opened::Session(Self {
            device_info,
            device_handshake,
            log_requests: LogRequests::new(),
            updates: DeviceUpdates::default(),
            reader,
            writer,
        }))
    }

    /// The Device updates this session takes part in: it sends their
    /// packages when the Device's status (and, for an OS update, the
    /// playback) calls for it. Without, it sends none.
    pub(crate) fn with_updates(mut self, updates: DeviceUpdates) -> Self {
        self.updates = updates;
        self
    }

    /// A handle for asking the Device of this session for its logs, once
    /// [`run`](Self::run) has taken the session over; it fails when the session
    /// has ended.
    pub(crate) fn logs(&self) -> SessionLogs {
        self.log_requests.handle()
    }

    /// The versions the Device daemon stated in the Handshake.
    pub fn device_handshake(&self) -> &Handshake {
        &self.device_handshake
    }

    /// What is known about the Device: `Some` from the Handshake on, then
    /// what the Device daemon reports once the session runs (the Device
    /// app's version arrives when the Device app has reported it, which may
    /// be later). The last value stays when the session ends.
    pub fn device_info(&self) -> watch::Receiver<Option<DeviceInfo>> {
        self.device_info.subscribe()
    }

    /// Forwards Now Playing from `media`, the Volume from `volume`, the
    /// computer's Clock from `clock` and the Device `settings` to the Device,
    /// and the Device's input actions to `media`'s transport controls and to
    /// `volume`, until the session ends.
    ///
    /// The `settings` go out right after the Clock, and again on every
    /// change, so they follow every Handshake; a closed channel keeps its
    /// last value. [`device_info`](Self::device_info) follows what the
    /// Device daemon reports.
    ///
    /// Sends a heartbeat every second, and ends with `Ok(())` when `media`
    /// stops, with [`SessionError::DeviceGone`] when the connection to the
    /// Device daemon is lost, and with [`SessionError::Silent`] when the
    /// Device daemon has sent nothing for 3 seconds. A transport control or
    /// Volume step that fails is logged and does not end the session: the
    /// next Now Playing or Volume shows the Device what actually happened.
    ///
    /// Transport controls run one after the other, apart from reading the
    /// Device, so a slow player does not hold up the Device's other messages.
    /// While one runs, one more may wait ([`WaitingControl`]); further ones
    /// are dropped, since a press is meant for now, not for whenever the
    /// player is done, except that a seek replaces a seek that waits: the
    /// last tap on the progress bar is where the user wants to be. Volume
    /// steps run one after the other too, apart from the transport controls,
    /// so a slow player does not hold them up.
    pub async fn run<M: MediaSource, V: VolumeControl, C: ComputerClock>(
        self,
        media: &M,
        volume: &V,
        clock: &C,
        settings: watch::Receiver<DeviceSettings>,
    ) -> Result<(), SessionError> {
        let Self {
            mut reader,
            mut writer,
            device_info,
            log_requests,
            updates,
            ..
        } = self;
        let awaiting_logs = AwaitingLogs::default();
        let waiting_control = WaitingControl::default();
        let (steps, pending_steps) = mpsc::channel(VOLUME_QUEUE);
        let (missing_artwork, wanted_artwork) = mpsc::channel(ARTWORK_REQUEST_QUEUE);
        let routes = Routes {
            controls: &waiting_control,
            steps,
            missing_artwork,
            device_info: &device_info,
            awaiting_logs: &awaiting_logs,
        };
        let changes = Changes {
            now_playing: media.now_playing(),
            volume: volume.volume(),
            settings,
            wanted_artwork,
            log_requests,
            awaiting_logs: &awaiting_logs,
            device_info: device_info.subscribe(),
            updates: updates.run(media.now_playing()),
        };
        tokio::select! {
            // In this order on every poll, so `carry_out` and `adjust` take an
            // action handed over by `receive_from_device` before that reads
            // on.
            biased;
            // `carry_out` never ends. The pending steps close only once
            // `receive_from_device` has dropped its sender, which means it
            // has ended, and that ends the session first.
            never = carry_out(media, &waiting_control) => match never {},
            () = adjust(volume, pending_steps) => Err(SessionError::DeviceGone),
            result = receive_from_device(&mut reader, routes) => result,
            result = send_to_device(&mut writer, changes, clock) => result,
        }
    }
}

/// What [`send_to_device`] tells the Device about.
struct Changes<'a> {
    now_playing: watch::Receiver<Option<NowPlaying>>,
    volume: watch::Receiver<Option<Volume>>,
    /// The settings that affect the Device.
    settings: watch::Receiver<DeviceSettings>,
    /// The Artwork the Device asked for.
    wanted_artwork: mpsc::Receiver<ArtworkId>,
    /// Requests for the Device's logs; each is put in `awaiting_logs` and the
    /// Device asked.
    log_requests: LogRequests,
    awaiting_logs: &'a AwaitingLogs,
    /// What the Device daemon reports, for the Device updates.
    device_info: watch::Receiver<Option<DeviceInfo>>,
    /// The Device updates over this session.
    updates: UpdateRun,
}

/// Sends the computer's Clock first, then the settings, then the current Now
/// Playing and Volume, then every change (the settings too), the
/// Artwork of Now Playing when the Device asks for it, and a heartbeat every
/// second ([`protocol::heartbeats`]). Nothing playing after something
/// playing goes out only once it has lasted [`NOTHING_PLAYING_HOLD`]
/// ([`Told`]). A change of position alone goes out only when it is more than
/// [`POSITION_TOLERANCE`] from where the Device has got to by itself
/// ([`Sent`]). The Clock goes out again when a look at it every
/// [`CLOCK_CHECK`] finds that the Device no longer shows the computer's
/// ([`ToldClock`]).
///
/// Artwork is prepared off this loop ([`ArtworkSupply`]), so Now Playing and
/// the Volume never wait for it. The bundled Device app and TinyThing OS go
/// out when the Device's status (and, for the OS, the playback) calls for
/// them ([`UpdateRun`]), one chunk at a time after
/// everything else, so the heartbeats and all other messages go out between
/// the chunks.
async fn send_to_device<C: ComputerClock>(
    writer: &mut MessageWriter<OwnedWriteHalf, TrayMessage>,
    changes: Changes<'_>,
    clock: &C,
) -> Result<(), SessionError> {
    let Changes {
        mut now_playing,
        mut volume,
        mut settings,
        mut wanted_artwork,
        mut log_requests,
        awaiting_logs,
        mut device_info,
        mut updates,
    } = changes;
    now_playing.mark_changed();
    device_info.mark_changed();
    volume.mark_changed();
    let mut artwork = ArtworkSupply::new(artwork::prepare);
    let mut told = Told::default();
    let mut heartbeats = protocol::heartbeats();
    let mut told_clock: Option<ToldClock> = None;
    if let Some(current) = read_clock(clock) {
        writer.send(&TrayMessage::Clock(current.clone())).await?;
        told_clock = Some(ToldClock::new(current));
    }
    let current = *settings.borrow_and_update();
    writer.send(&TrayMessage::Settings(current)).await?;
    let mut clock_checks = tokio::time::interval_at(Instant::now() + CLOCK_CHECK, CLOCK_CHECK);
    clock_checks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let message = tokio::select! {
            // In this order on every poll: the parts of a Device update come
            // last, so whatever else falls due never waits for more than the
            // one chunk being written.
            biased;
            changed = now_playing.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
                let current = now_playing.borrow_and_update();
                let now = Instant::now();
                let message = current.as_ref().map(|current| current.to_device(now));
                if !told.changed(message.as_ref(), now) {
                    continue;
                }
                // The Artwork follows what the Device is told, so while
                // nothing playing is held back, the Device still gets the
                // Artwork of what it shows.
                artwork.now_playing(current.as_ref().and_then(|current| current.artwork.as_ref()));
                TrayMessage::NowPlaying(message)
            }
            () = told.nothing_due() => {
                told = Told::Nothing;
                artwork.now_playing(None);
                TrayMessage::NowPlaying(None)
            }
            // Never fails: the channel stays open as long as the
            // `VolumeControl` lives, which outlives the session.
            Ok(()) = volume.changed() => {
                TrayMessage::Volume(volume.borrow_and_update().map(protocol::Volume::from))
            }
            // A closed channel keeps its last value: nothing more to send.
            Ok(()) = settings.changed() => {
                TrayMessage::Settings(*settings.borrow_and_update())
            }
            // Closes only when `receive_from_device` has ended, which ends
            // the session.
            Some(id) = wanted_artwork.recv() => match artwork.wanted(id) {
                Some(answer) => answer,
                None => continue,
            },
            finished = artwork.finished() => match finished {
                Some(answer) => answer,
                None => continue,
            },
            // Waits for the answer before the Device is asked, so the answer
            // cannot arrive before there is someone to give it to. A closed
            // channel disables this: nothing more to ask.
            Some(reply) = log_requests.next() => {
                awaiting_logs.wait(reply);
                TrayMessage::RequestLogs
            }
            _ = heartbeats.tick() => TrayMessage::Heartbeat,
            _ = clock_checks.tick() => {
                let Some(current) = read_clock(clock) else { continue };
                if told_clock.as_ref().is_some_and(|told| told.agrees(&current)) {
                    continue;
                }
                told_clock = Some(ToldClock::new(current.clone()));
                TrayMessage::Clock(current)
            }
            // The sender lives as long as the session.
            Ok(()) = device_info.changed() => {
                if let Some(info) = device_info.borrow_and_update().as_ref() {
                    updates.status(&info.status.update);
                }
                continue;
            }
            () = updates.changed() => continue,
            () = std::future::ready(()), if updates.sending() => {
                let Some(part) = updates.next_part() else { continue };
                writer.send(&TrayMessage::Update(part)).await?;
                // Lets the reading of the Device run between the chunks, also
                // when writing never has to wait.
                tokio::task::yield_now().await;
                continue;
            }
        };
        writer.send(&message).await?;
    }
}

/// What the Device was last told about Now Playing, which decides whether a
/// change goes out at once. Nothing playing after something playing is held
/// back for [`NOTHING_PLAYING_HOLD`]; something playing goes out at once
/// unless the Device already shows it ([`Sent::agrees`]), and drops nothing
/// playing held back; nothing playing after nothing playing changes nothing.
#[derive(Debug, Default)]
enum Told {
    /// Nothing yet in this session: whatever plays goes out at once.
    #[default]
    NotYet,
    Something(Sent),
    /// Something, and nothing playing is held back until then.
    SomethingUntil(Sent, Instant),
    Nothing,
}

impl Told {
    /// Now Playing changed to `current` (`None` for nothing playing), as the
    /// Device would be told it at `now`. Returns whether it goes out now,
    /// and if so takes it as told.
    fn changed(&mut self, current: Option<&protocol::NowPlaying>, now: Instant) -> bool {
        let (next, goes_out) = match (std::mem::take(self), current) {
            (Self::Something(sent) | Self::SomethingUntil(sent, _), Some(current))
                if sent.agrees(current, now) =>
            {
                (Self::Something(sent), false)
            }
            (_, Some(current)) => (
                Self::Something(Sent {
                    message: current.clone(),
                    at: now,
                }),
                true,
            ),
            (Self::NotYet, None) => (Self::Nothing, true),
            (Self::Something(sent), None) => (
                Self::SomethingUntil(sent, now + NOTHING_PLAYING_HOLD),
                false,
            ),
            (held @ (Self::SomethingUntil(..) | Self::Nothing), None) => (held, false),
        };
        *self = next;
        goes_out
    }

    /// Finishes when nothing playing held back is due to go out; never while
    /// none is held back.
    async fn nothing_due(&self) {
        match self {
            Self::SomethingUntil(_, until) => tokio::time::sleep_until(*until).await,
            Self::NotYet | Self::Something(_) | Self::Nothing => std::future::pending().await,
        }
    }
}

/// Something playing that the Device was told, and when.
#[derive(Debug)]
struct Sent {
    message: protocol::NowPlaying,
    at: Instant,
}

impl Sent {
    /// Whether the Device, told this, already shows `current` at `now`: the
    /// same in everything but the position, and the position it has moved
    /// on to by itself within [`POSITION_TOLERANCE`] of `current`'s.
    fn agrees(&self, current: &protocol::NowPlaying, now: Instant) -> bool {
        let shown = self
            .message
            .clone()
            .aged(now.saturating_duration_since(self.at));
        let mut aligned = current.clone();
        if let (Some(aligned), Some(shown)) = (&mut aligned.progress, shown.progress)
            && aligned.position().abs_diff(shown.position()) <= POSITION_TOLERANCE
        {
            *aligned = aligned.with_position(shown.position());
        }
        aligned == shown
    }
}

/// The computer's clock as the Device is told it: with today's date and the
/// next days' ([`DATE_DAYS`]), and every text shortened to what a Clock
/// holds. `None` (logged) for a wall time before 1970, which is a clock not
/// set at all, and for one after the year 9999: the Device shows no time
/// rather than a wrong one.
fn read_clock<C: ComputerClock>(clock: &C) -> Option<protocol::Clock> {
    let LocalTime {
        utc,
        utc_offset,
        hour_cycle,
    } = clock.now();
    let Ok(utc) = utc.duration_since(SystemTime::UNIX_EPOCH) else {
        tracing::debug!(
            "cannot tell the Device the computer's clock: it is before 1970, not set at all"
        );
        return None;
    };
    let hour_cycle = match hour_cycle {
        HourCycle::TwentyFour => HourCycle::TwentyFour,
        HourCycle::Twelve { am, pm } => HourCycle::Twelve {
            am: shortened(am),
            pm: shortened(pm),
        },
    };
    // Saturates for a wall time after the year 9999, which the Clock
    // refuses below.
    let today = utc_offset.local_day(utc);
    let dates = (0..DATE_DAYS)
        .filter_map(|ahead| {
            let day = today.checked_add(ahead)?;
            let text = shortened(clock.date_text(day)?);
            Some(DateText { day, text })
        })
        .collect();
    match protocol::Clock::new(utc, utc_offset, hour_cycle, dates) {
        Ok(made) => Some(made),
        Err(error) => {
            tracing::debug!(%error, "cannot tell the Device the computer's clock");
            None
        }
    }
}

/// `text` cut to at most [`MAX_DATE_TEXT`] bytes, at a character boundary.
fn shortened(mut text: String) -> String {
    if text.len() > MAX_DATE_TEXT {
        let end = (0..=MAX_DATE_TEXT)
            .rev()
            .find(|&end| text.is_char_boundary(end))
            .unwrap_or(0);
        text.truncate(end);
    }
    text
}

/// The Clock the Device was last told, and when.
#[derive(Debug)]
struct ToldClock {
    clock: protocol::Clock,
    at: Instant,
}

impl ToldClock {
    fn new(clock: protocol::Clock) -> Self {
        Self {
            clock,
            at: Instant::now(),
        }
    }

    /// Whether the Device, told this, already shows `current`: the same
    /// offset, hour cycle and dates, and the wall time it has moved on to by
    /// itself within [`CLOCK_TOLERANCE`] of `current`'s.
    fn agrees(&self, current: &protocol::Clock) -> bool {
        let shown = self.clock.clone().aged(self.at.elapsed());
        shown.utc().abs_diff(current.utc()) <= CLOCK_TOLERANCE
            && shown.utc_offset() == current.utc_offset()
            && shown.hour_cycle() == current.hour_cycle()
            && shown.dates() == current.dates()
    }
}

/// Where [`receive_from_device`] hands what the Device asks for over to.
struct Routes<'a> {
    controls: &'a WaitingControl,
    steps: mpsc::Sender<Step>,
    missing_artwork: mpsc::Sender<ArtworkId>,
    /// Takes in what the Device daemon reports about the Device.
    device_info: &'a watch::Sender<Option<DeviceInfo>>,
    /// Who is waiting for the Device's logs.
    awaiting_logs: &'a AwaitingLogs,
}

/// What an input action from the Device acts on.
enum Route {
    Control(TransportControl),
    Volume(Step),
}

fn route(action: InputAction) -> Route {
    match action {
        InputAction::PlayPause => Route::Control(TransportControl::TogglePlayPause),
        InputAction::Previous => Route::Control(TransportControl::Previous),
        InputAction::Next => Route::Control(TransportControl::Next),
        InputAction::VolumeUp => Route::Volume(Step::Up),
        InputAction::VolumeDown => Route::Volume(Step::Down),
        InputAction::Seek(position) => Route::Control(TransportControl::Seek(position)),
    }
}

/// Passes each input action from the Device on to [`carry_out`] or
/// [`adjust`], dropping it when they have no room for it, and each request for
/// Artwork on to [`send_to_device`], until the Device daemon closes the
/// connection or falls silent ([`Silence`]).
async fn receive_from_device(
    reader: &mut MessageReader<OwnedReadHalf, DeviceMessage>,
    routes: Routes<'_>,
) -> Result<(), SessionError> {
    let mut silence = Silence::new();
    loop {
        let message = tokio::select! {
            // Both are cancel-safe.
            message = reader.recv() => message?,
            () = silence.dead() => return Err(SessionError::Silent),
        };
        silence.heard();
        let Some(message) = message else { break };
        match message {
            // Its arrival is all that counts.
            DeviceMessage::Heartbeat => {}
            DeviceMessage::Input(action) => {
                tracing::debug!(?action, "input action from the Device");
                let handed_over = match route(action) {
                    Route::Control(control) => routes.controls.offer(control),
                    Route::Volume(step) => routes.steps.try_send(step).is_ok(),
                };
                if !handed_over {
                    tracing::debug!(?action, "still busy with earlier input actions; dropped");
                }
                // `carry_out` and `adjust` run in this task: give them the
                // chance (they are polled first) to take the action before
                // the next message is read, so presses that arrive in one read
                // count as one after the other, not as presses during a
                // control still running.
                tokio::task::yield_now().await;
            }
            DeviceMessage::Status(status) => {
                // Notifies also when the status equals the last one: the
                // Device daemon reports every App update refusal anew, and a
                // refusal identical to the one before is news to the App
                // update that is sending.
                routes.device_info.send_modify(|info| {
                    if let Some(info) = info {
                        info.status = status;
                    }
                });
            }
            DeviceMessage::Logs(part) => routes.awaiting_logs.part(part),
            DeviceMessage::MissingArtwork(id) => {
                tracing::debug!(?id, "the Device asks for Artwork");
                // Never waited on, so reading from the Device never waits
                // for writing to it.
                match routes.missing_artwork.try_send(id) {
                    Ok(()) => {}
                    Err(TrySendError::Full(_)) => {
                        tracing::debug!(?id, "too many requests for Artwork waiting; dropped");
                    }
                    // `send_to_device` has ended, which ends the session.
                    Err(TrySendError::Closed(_)) => {}
                }
            }
        }
    }
    Err(SessionError::DeviceGone)
}

/// The transport control that waits while another runs: at most one, as
/// more would only replay stale presses once a slow player answers. A seek
/// replaces a seek that waits, so of several taps on the progress bar the
/// last one is carried out.
#[derive(Debug, Default)]
struct WaitingControl {
    control: Mutex<Option<TransportControl>>,
    offered: Notify,
}

impl WaitingControl {
    /// Lets `control` wait if nothing waits, or if it and the one waiting
    /// are both seeks. Returns whether it waits now; otherwise it is dropped.
    fn offer(&self, control: TransportControl) -> bool {
        let mut waiting = self.lock();
        let taken = match (*waiting, control) {
            (None, _) | (Some(TransportControl::Seek(_)), TransportControl::Seek(_)) => {
                *waiting = Some(control);
                true
            }
            (Some(_), _) => false,
        };
        drop(waiting);
        if taken {
            self.offered.notify_one();
        }
        taken
    }

    /// The control that waits, once there is one. For one taker only.
    async fn next(&self) -> TransportControl {
        loop {
            if let Some(control) = self.lock().take() {
                return control;
            }
            // A control offered since the check above left a permit, so
            // this returns at once.
            self.offered.notified().await;
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<TransportControl>> {
        // An `Option` of a `Copy` value is consistent even if a holder
        // panicked.
        self.control.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Carries out the transport controls that wait in `waiting` on `media`, one
/// after the other. Never ends: the session ends when the Device does.
async fn carry_out<M: MediaSource>(media: &M, waiting: &WaitingControl) -> Infallible {
    loop {
        let control = waiting.next().await;
        match media.control(control).await {
            Ok(()) => {}
            // Every press while nothing plays ends up here; nothing is wrong.
            Err(error @ ControlError::NoMediaSession) => {
                tracing::debug!(?control, %error, "transport control from the Device not carried out");
            }
            Err(error) => {
                tracing::warn!(?control, %error, "cannot carry out a transport control from the Device");
            }
        }
    }
}

/// Carries out the Volume steps in `pending` on `volume`, one after the
/// other, until `pending` closes.
async fn adjust<V: VolumeControl>(volume: &V, mut pending: mpsc::Receiver<Step>) {
    while let Some(step) = pending.recv().await {
        match volume.step(step).await {
            Ok(()) => {}
            // Every step while the computer has no output device ends up
            // here; nothing is wrong.
            Err(error @ VolumeError::NoOutputDevice) => {
                tracing::debug!(?step, %error, "Volume step from the Device not carried out");
            }
            Err(error) => {
                tracing::warn!(?step, %error, "cannot carry out a Volume step from the Device");
            }
        }
    }
}
