//! The screen: shows what the Device daemon sends and turns dial, button and
//! touch input into input actions.

use crate::artworks::{Artworks, Shown, TakenIn};
use crate::backlight::{ScreenBacklight, Woke};
use crate::clock_face::{Activity, ClockScreen};
use crate::input::DeviceAction;
use crate::line_scroll::{Line, LineScroll};
use crate::play_pause::PlayPause;
use crate::progress::Progress;
use crate::{AppWindow, Look, Motion, input};
use protocol::local::DaemonMessage;
use protocol::{
    Artwork, ArtworkId, Backlight, Clock, DeviceSettings, ImageError, InputAction, NowPlaying,
    PlaybackState, Volume,
};
use slint::{Color, ComponentHandle, Image, Rgb8Pixel, SharedPixelBuffer, Timer, TimerMode};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
use tokio::sync::watch;

pub use crate::line_scroll::{SCROLL_END_HOLD, SCROLL_START_DELAY};

/// How often the progress bar moves on while playing. Often enough that the
/// bar moves smoothly (a pixel or less a step for a song of a few minutes)
/// and the shown second changes on time, rarely enough that the Device
/// redraws only a few small areas a second; while paused it does not redraw
/// at all.
pub const PROGRESS_TICK: Duration = Duration::from_millis(250);

/// How long a play/pause toggled on the Device, or a seek, is shown without
/// the Tray app confirming it. The Tray app answers within a fraction of a
/// second when the player follows the command; after this long it is not
/// going to.
///
/// Must outlast the Tray app's limit for a player to accept a command
/// (`CONTROL_TIMEOUT` in the Windows adapter, 2 s) plus the round trip of the
/// Now Playing that follows, or a slow but successful toggle snaps back
/// before the player's answer arrives.
pub const OPTIMISTIC_HOLD: Duration = Duration::from_secs(3);

/// How long the Volume indicator stays after the last dial turn or Volume
/// change.
pub const VOLUME_INDICATOR_HOLD: Duration = Duration::from_millis(1500);

/// How long a new song waits for its own Artwork, the screen showing what
/// it showed before, so that it fades in once with that Artwork: neither
/// over the previous song's image nor over an empty Artwork box. One wait
/// covers both steps, counted from the new song's first Now Playing: until
/// a Now Playing of it names Artwork of its own (players report a new title
/// before its image, with the previous image or none meanwhile), and until
/// that Artwork is here (the Device daemon may have to ask the Tray app for
/// it). After this long the song shows as it is: with the previous image if
/// that is what it names (the next song of an album with the same cover),
/// without Artwork if it names none, or with the empty box while its
/// Artwork is on its way, which then fades in when it arrives.
///
/// Measured (tickets 05 and 18): a browser's YouTube hover preview names
/// its image 30 to 60 ms after its title, TIDAL about 216 ms after; the
/// round trip for Artwork the Device daemon does not keep (it asks, the
/// Tray app prepares the Artwork, the Device app decodes it) took 17 to
/// 34 ms in the Simulator with release builds. 300 ms covers a TIDAL song
/// change with room for the real Device's slower link and CPU. The price:
/// a new song that names no Artwork of its own (none, or the next song of
/// an album with the same cover) shows 300 ms after the change. Debug
/// builds optimise the dependencies (`[profile.dev.package."*"]` in the
/// workspace `Cargo.toml`), which brings their round trip to about 0.27 s,
/// the edge of this wait, so the empty box can still show now and then in
/// a debug build.
pub const ARTWORK_WAIT: Duration = Duration::from_millis(300);

/// How long nothing has to play (nothing, or a song paused) before the
/// Clock screen shows by itself.
pub const IDLE_AFTER: Duration = Duration::from_secs(2 * 60);

/// How far a song change's fade may have got for a further change to join
/// it: Artwork that arrives just after [`ARTWORK_WAIT`] ran out (so the
/// empty box never shows in full), or a new song during the fade whose
/// wait ends while the fade still runs. Later, the further change starts a
/// fade of its own from what is shown, so it never all but jumps in with
/// the little that is left of the running fade.
pub const JOIN_FADE_BEFORE: f32 = 0.5;

/// How soon to look again whether a fade has ended, should its time be up
/// before its last frame.
const FADE_END_RECHECK: Duration = Duration::from_millis(16);

/// The screen of one window. Lives on the UI thread.
///
/// Input on the window acts only while the `Screen` exists, so keep it for as
/// long as the window runs.
pub struct Screen {
    state: Rc<State>,
}

struct State {
    window: AppWindow,
    play_pause: RefCell<PlayPause>,
    /// Ends an optimistic play/pause that the Tray app did not confirm.
    hold: Timer,
    /// The Volume last reported; `None` while it is not known.
    volume: Cell<Option<Volume>>,
    /// Hides the Volume indicator once the Volume rests.
    volume_hold: Timer,
    /// When the title scrolls ([`LineScroll`]).
    title_scroll: Rc<LineScroll>,
    /// When the artist scrolls.
    artist_scroll: Rc<LineScroll>,
    /// The Artworks held, ready to draw. During a song change the window's
    /// `previous` look holds the previous song's images too, until the fade
    /// ends.
    artworks: RefCell<Artworks<DrawnArtwork>>,
    /// The song shown, for telling whether a Now Playing is a new song.
    on_screen: RefCell<OnScreen>,
    /// A new song waiting for its own Artwork ([`ARTWORK_WAIT`]); only its
    /// play/pause shows yet.
    awaited: RefCell<Option<Awaited>>,
    /// Ends the wait for `awaited`'s Artwork.
    artwork_wait: Timer,
    /// `None` while nothing plays or Now Playing has no duration.
    progress: RefCell<Option<Progress>>,
    /// Moves the progress bar on while playing.
    progress_tick: Timer,
    /// Ends a seek on the Device that the Tray app did not confirm.
    seek_hold: Timer,
    /// Lets go of the previous look once its fade has ended.
    fade_end: Timer,
    /// Whether the Device is Connected, as the Device daemon last said.
    connected: Cell<bool>,
    /// The computer's Clock, known once the Device has been Connected (since
    /// the Device app started, or the Device daemon kept it from before),
    /// and whether the Clock or Now Playing shows.
    clock_screen: RefCell<ClockScreen>,
    /// Changes the screen when [`ClockScreen::next_change`] comes: turns the
    /// minute while the Clock shows, or shows the Clock once nothing has
    /// played for [`IDLE_AFTER`].
    clock_screen_timer: Timer,
    /// How bright the screen is: what the settings, the input, what plays and
    /// the connection say, shown and told to the Device daemon
    /// ([`Screen::backlight`]).
    backlight: Rc<ScreenBacklight>,
    /// The monotonic time, by which everything on the screen moves on.
    now_fn: Rc<dyn Fn() -> Instant>,
    send: Box<dyn Fn(InputAction)>,
}

/// A Now Playing waiting for its Artwork.
struct Awaited {
    now_playing: NowPlaying,
    /// When `now_playing` arrived, as of which its position holds.
    received: Instant,
    /// When the wait began; a Now Playing replacing the awaited one waits
    /// no longer than the first did.
    since: Instant,
}

/// What the screen shows of Now Playing, as far as telling a new song's own
/// Artwork from the previous song's goes.
#[derive(Debug, Default)]
enum OnScreen {
    /// Nothing yet since the Device app started: the first Now Playing is
    /// the one the Device daemon kept, a song change settled already, so it
    /// waits only for Artwork that is not here.
    #[default]
    NotYet,
    Nothing {
        /// The Artwork of the song shown before, which a player may still
        /// name for the next song, as it does while a song is shown.
        last_artwork: Option<ArtworkId>,
    },
    Song {
        title: String,
        artist: String,
    },
}

impl OnScreen {
    /// What the screen shows once it shows `now_playing`, after what it
    /// shows now (`self`), whose song names `named`.
    fn after(&self, now_playing: Option<&NowPlaying>, named: Option<ArtworkId>) -> Self {
        match (now_playing, self) {
            (Some(now_playing), _) => Self::Song {
                title: now_playing.title.clone(),
                artist: now_playing.artist.clone(),
            },
            (None, Self::Nothing { last_artwork }) => Self::Nothing {
                last_artwork: *last_artwork,
            },
            (None, Self::NotYet | Self::Song { .. }) => Self::Nothing {
                last_artwork: named,
            },
        }
    }

    /// Whether `now_playing` is another song than the one shown that names
    /// no Artwork of its own yet: none, or the one the song shown names
    /// (`named`), or, while nothing shows, the one shown last.
    fn awaits_own_artwork(&self, now_playing: &NowPlaying, named: Option<ArtworkId>) -> bool {
        let previous_artwork = match self {
            Self::NotYet => return false,
            Self::Song { title, artist }
                if *title == now_playing.title && *artist == now_playing.artist =>
            {
                return false;
            }
            Self::Song { .. } => named,
            Self::Nothing { last_artwork } => *last_artwork,
        };
        now_playing.artwork.is_none() || now_playing.artwork == previous_artwork
    }
}

/// An Artwork decoded for drawing.
struct DrawnArtwork {
    image: Image,
    backdrop: Image,
    accent: Color,
}

impl Screen {
    /// Takes over `window`'s input: each input action goes to `send`.
    pub fn new(window: &AppWindow, send: impl Fn(InputAction) + 'static) -> Self {
        Self::with_clock(window, send, Instant::now)
    }

    /// Like [`new`](Self::new), with the screen moving on by `now` rather
    /// than the system's monotonic clock; for tests.
    pub fn with_clock(
        window: &AppWindow,
        send: impl Fn(InputAction) + 'static,
        now: impl Fn() -> Instant + 'static,
    ) -> Self {
        let now: Rc<dyn Fn() -> Instant> = Rc::new(now);
        let started = now();
        let state = Rc::new(State {
            window: window.clone_strong(),
            play_pause: RefCell::new(PlayPause::new()),
            hold: Timer::default(),
            volume: Cell::new(None),
            volume_hold: Timer::default(),
            title_scroll: LineScroll::new(window, Line::Title),
            artist_scroll: LineScroll::new(window, Line::Artist),
            artworks: RefCell::new(Artworks::default()),
            on_screen: RefCell::new(OnScreen::NotYet),
            awaited: RefCell::new(None),
            artwork_wait: Timer::default(),
            progress: RefCell::new(None),
            progress_tick: Timer::default(),
            seek_hold: Timer::default(),
            fade_end: Timer::default(),
            connected: Cell::new(false),
            clock_screen: RefCell::new(ClockScreen::new(IDLE_AFTER, started)),
            clock_screen_timer: Timer::default(),
            backlight: ScreenBacklight::new(window, Rc::clone(&now)),
            now_fn: now,
            send: Box::new(send),
        });
        // The window holds only weak references, so dropping the `Screen`
        // frees it even though the window outlives it.
        let weak = Rc::downgrade(&state);
        state.backlight.on_dark_changed(move || {
            if let Some(state) = weak.upgrade() {
                state.show_lines_seen();
            }
        });
        let weak = Rc::downgrade(&state);
        window.on_device_input(move |device_input| {
            match input::device_input_action(device_input) {
                DeviceAction::Input(action) => act(&weak, action),
                DeviceAction::Back => back(&weak),
                DeviceAction::ToggleScreen => toggle_screen(&weak),
            }
        });
        let weak = Rc::downgrade(&state);
        window.on_touch_control(move |control| {
            act(&weak, input::touch_control_action(control));
        });
        let weak = Rc::downgrade(&state);
        window.on_title_tapped(move || {
            if let Some(state) = acting(&weak) {
                state.title_scroll.tapped();
            }
        });
        let weak = Rc::downgrade(&state);
        window.on_artist_tapped(move || {
            if let Some(state) = acting(&weak) {
                state.artist_scroll.tapped();
            }
        });
        let weak = Rc::downgrade(&state);
        window.on_seek(move |fraction| seek(&weak, fraction));
        let weak = Rc::downgrade(&state);
        window.on_touched(move || {
            if let Some(state) = weak.upgrade() {
                // A touch that hits no control; one that hits a control acts
                // through `touch_control`. While the screen is off this is
                // the touch that only wakes it, which the window hands over
                // instead of any control.
                // It acts on nothing, so the result of the wake is of no
                // interest.
                let _ = state.backlight.wake();
            }
        });
        Self { state }
    }

    /// How bright the screen is meant to be, as it changes: the Device app's
    /// choice, for the Device daemon to apply to the hardware (ADR-0006). Full
    /// brightness until settings say otherwise. The Simulator also shows it
    /// with a black overlay, unless the window's `draws-overlay` is off.
    pub fn backlight(&self) -> watch::Receiver<Backlight> {
        self.state.backlight.receiver()
    }

    /// Whether the timer that moves the progress bar on runs: only while
    /// the bar moves, so a paused, ended or empty screen costs no CPU.
    pub fn ticking(&self) -> bool {
        self.state.progress_tick.running()
    }

    /// Updates the screen for `message`. Until a message says that the
    /// Device is Connected, the screen says that it is not; until one brings
    /// the computer's Clock, there is no Clock screen. A message that
    /// changes the Artwork, Backdrop, title or artist shown fades them in
    /// ([`State::change_look`]); everything else changes at once. A new
    /// song waits for its own Artwork first ([`State::report_now_playing`]).
    pub fn show(&self, message: DaemonMessage) {
        match message {
            DaemonMessage::NowPlaying(now_playing) => self.state.report_now_playing(now_playing),
            DaemonMessage::Volume(volume) => self.state.report_volume(volume),
            DaemonMessage::Artwork(artwork) => {
                let id = artwork.id();
                let decoding = Instant::now();
                let taken = self
                    .state
                    .artworks
                    .borrow_mut()
                    .take_in(id, || DrawnArtwork::decode(&artwork));
                match taken {
                    Ok(TakenIn::Drawn) => tracing::debug!(
                        ?id,
                        decode_ms = decoding.elapsed().as_millis(),
                        "Artwork from the Device daemon"
                    ),
                    Ok(TakenIn::HeldAlready) => {
                        tracing::debug!(?id, "Artwork from the Device daemon, held already");
                    }
                    Err(error) => tracing::warn!(?id, %error, "cannot draw the Artwork"),
                }
                self.state.artwork_news(id);
            }
            DaemonMessage::ArtworkUnavailable(id) => {
                self.state.artworks.borrow_mut().take_in_unavailable(id);
                self.state.artwork_news(id);
            }
            DaemonMessage::Connected(connected) => {
                self.state.connected.set(connected);
                self.state.window.set_connected(connected);
                self.state.backlight.connected(connected);
                // Whether anything plays depends on it.
                self.state.update_idle();
            }
            DaemonMessage::Clock(clock) => self.state.report_clock(clock),
            DaemonMessage::Settings(settings) => self.state.report_settings(settings),
        }
    }
}

impl DrawnArtwork {
    fn decode(artwork: &Artwork) -> Result<Self, ImageError> {
        let protocol::Rgb { r, g, b } = artwork.accent();
        Ok(Self {
            image: slint_image(artwork.image())?,
            backdrop: slint_image(artwork.backdrop())?,
            accent: Color::from_rgb_u8(r, g, b),
        })
    }
}

/// `duration` as a clock shows it, in whole seconds: `5:31`, or `1:05:03`
/// from an hour on.
fn clock_time(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// `image` decoded straight into the buffer Slint draws from.
fn slint_image(image: &protocol::Image) -> Result<Image, ImageError> {
    // An Artwork's images have readable headers; were one not readable,
    // decoding it into an empty buffer reports why.
    let (width, height) = image.size().unwrap_or((0, 0));
    let mut pixels = SharedPixelBuffer::<Rgb8Pixel>::new(width, height);
    image.decode_into(pixels.make_mut_bytes())?;
    Ok(Image::from_rgb8(pixels))
}

/// Input on the Device (touch, dial or button) meant to do something: wakes a
/// dimmed or dark screen, and gives the state when the input goes on to act.
/// A screen that was dark only wakes, whoever touched the Device did not see
/// what the control was; so does `None` after the state is gone. Every input
/// that acts goes through here.
fn acting(state: &Weak<State>) -> Option<Rc<State>> {
    let state = state.upgrade()?;
    match state.backlight.wake() {
        Woke::AlreadyOn => Some(state),
        Woke::JustWoke => None,
    }
}

/// Button 4: turns the screen off by hand, or, on a dimmed or dark screen,
/// wakes it and does nothing more. It acts on the backlight only, so it does
/// not go through [`acting`].
fn toggle_screen(state: &Weak<State>) {
    if let Some(state) = state.upgrade() {
        state.backlight.button_4();
    }
}

/// The user tapped the progress bar `fraction` of the way along: seeks
/// there, unless the Media session cannot seek.
fn seek(state: &Weak<State>, fraction: f32) {
    let Some(state) = acting(state) else {
        return;
    };
    let position = state
        .progress
        .borrow()
        .as_ref()
        .and_then(|progress| progress.seek_position(fraction));
    if let Some(position) = position {
        carry_out(&state, InputAction::Seek(position));
    }
}

/// The back button: switches between Now Playing and the Clock, once the
/// Clock is known ([`ClockScreen::back`]).
fn back(state: &Weak<State>) {
    let Some(state) = acting(state) else {
        return;
    };
    let now = state.now();
    state.clock_screen.borrow_mut().back(now);
    state.show_screen();
}

/// The user asked for `action` on the Device.
fn act(state: &Weak<State>, action: InputAction) {
    if let Some(state) = acting(state) {
        carry_out(&state, action);
    }
}

/// Carries out `action`: play/pause and seek show their result at once, a
/// Volume step shows the Volume indicator; every action goes to the Device
/// daemon.
fn carry_out(state: &Rc<State>, action: InputAction) {
    match action {
        InputAction::PlayPause => {
            state.play_pause.borrow_mut().toggle();
            state.show_play_pause();
            let weak = Rc::downgrade(state);
            // Restarts the hold when it is running already.
            state
                .hold
                .start(TimerMode::SingleShot, OPTIMISTIC_HOLD, move || {
                    if let Some(state) = weak.upgrade() {
                        state.play_pause.borrow_mut().expire();
                        state.show_play_pause();
                    }
                });
        }
        // The indicator shows the level last reported; the Tray app reports
        // the new one a moment later. Without a known Volume there is nothing
        // to show.
        InputAction::VolumeUp | InputAction::VolumeDown => {
            if state.volume.get().is_some() {
                state.show_volume_indicator();
            }
        }
        InputAction::Seek(position) => {
            let now = state.now();
            if let Some(progress) = state.progress.borrow_mut().as_mut() {
                progress.seek(position, now);
            }
            state.show_progress();
            let weak = Rc::downgrade(state);
            // Restarts the hold when it is running already.
            state
                .seek_hold
                .start(TimerMode::SingleShot, OPTIMISTIC_HOLD, move || {
                    if let Some(state) = weak.upgrade() {
                        let now = state.now();
                        if let Some(progress) = state.progress.borrow_mut().as_mut() {
                            progress.expire_seek(now);
                        }
                        state.show_progress();
                    }
                });
        }
        InputAction::Previous | InputAction::Next => {}
    }
    (state.send)(action);
}

impl State {
    /// Shows `now_playing`, or, when it waits for its own Artwork
    /// ([`waits`](Self::waits)), keeps the screen as it is until a Now
    /// Playing that needs no wait arrives, or that Artwork (or word that it
    /// cannot be had) does, for at most [`ARTWORK_WAIT`] from the first Now
    /// Playing that waited; then the song fades in once, with its Artwork.
    /// Meanwhile only its play/pause shows, as the play/pause control acts
    /// on it. A newer Now Playing replaces the one waiting, or, when it
    /// needs no wait (nothing playing, say, or the song shown once more),
    /// ends the wait and shows at once.
    fn report_now_playing(self: &Rc<Self>, now_playing: Option<NowPlaying>) {
        let now_playing = match now_playing {
            Some(now_playing) if self.waits(&now_playing) => now_playing,
            now_playing => {
                self.artwork_wait.stop();
                self.awaited.take();
                self.show_now_playing(now_playing);
                return;
            }
        };
        self.play_pause.borrow_mut().report(now_playing.playback);
        self.show_play_pause();
        let since = match self.awaited.take() {
            Some(awaited) => awaited.since,
            None => {
                let weak = Rc::downgrade(self);
                self.artwork_wait
                    .start(TimerMode::SingleShot, ARTWORK_WAIT, move || {
                        if let Some(state) = weak.upgrade() {
                            state.end_wait("the wait for its Artwork ran out");
                        }
                    });
                self.now()
            }
        };
        self.awaited.replace(Some(Awaited {
            now_playing,
            received: self.now(),
            since,
        }));
    }

    /// Whether `now_playing` waits for its own Artwork: it names Artwork
    /// that is not here ([`Artworks::lacks`]), or it is a new song that
    /// names none of its own yet ([`OnScreen::awaits_own_artwork`]).
    fn waits(&self, now_playing: &NowPlaying) -> bool {
        let artworks = self.artworks.borrow();
        now_playing.artwork.is_some_and(|id| artworks.lacks(id))
            || self
                .on_screen
                .borrow()
                .awaits_own_artwork(now_playing, artworks.named())
    }

    /// The Artwork `id`, or word that it cannot be had, has arrived: ends
    /// the wait for it, or shows it with the Now Playing shown.
    fn artwork_news(self: &Rc<Self>, id: ArtworkId) {
        let wait_over = self
            .awaited
            .borrow()
            .as_ref()
            .is_some_and(|awaited| !self.waits(&awaited.now_playing));
        if wait_over {
            self.artwork_wait.stop();
            self.end_wait("its Artwork arrived");
        } else if self.artworks.borrow().named() == Some(id) {
            self.change_look(|| self.show_artwork());
        }
    }

    /// Shows the Now Playing waiting for its Artwork, with its Artwork if it
    /// is here.
    fn end_wait(self: &Rc<Self>, why: &str) {
        let Some(Awaited {
            now_playing,
            received,
            since,
        }) = self.awaited.take()
        else {
            return;
        };
        let now = self.now();
        tracing::debug!(
            id = ?now_playing.artwork,
            waited_ms = now.saturating_duration_since(since).as_millis(),
            "showing the new song: {why}"
        );
        // Its position has moved on while it waited.
        self.show_now_playing(Some(
            now_playing.aged(now.saturating_duration_since(received)),
        ));
    }

    /// Shows `now_playing`, the look fading in when it changes.
    fn show_now_playing(self: &Rc<Self>, now_playing: Option<NowPlaying>) {
        self.change_look(|| {
            let window = &self.window;
            window.set_has_now_playing(now_playing.is_some());
            let on_screen = self
                .on_screen
                .borrow()
                .after(now_playing.as_ref(), self.artworks.borrow().named());
            self.on_screen.replace(on_screen);
            self.artworks.borrow_mut().name(
                now_playing
                    .as_ref()
                    .and_then(|now_playing| now_playing.artwork),
            );
            self.show_artwork();
            let (title, artist, playback, progress) = now_playing
                .map(|now_playing| {
                    (
                        now_playing.title,
                        now_playing.artist,
                        now_playing.playback,
                        now_playing.progress,
                    )
                })
                .unwrap_or((String::new(), String::new(), PlaybackState::Paused, None));
            let same_title = window.get_now_playing_title() == title.as_str();
            let same_artist = window.get_now_playing_artist() == artist.as_str();
            let same_song = same_title && same_artist;
            window.set_now_playing_title(title.into());
            window.set_now_playing_artist(artist.into());
            if !same_title {
                self.title_scroll.text_changed();
            }
            if !same_artist {
                self.artist_scroll.text_changed();
            }
            // The holds keep running: should this report end an
            // optimistic state, the expiry later changes nothing.
            self.play_pause.borrow_mut().report(playback);
            self.report_progress(progress, playback, same_song);
            self.show_play_pause();
        });
    }

    /// Makes `change` to the screen, and fades in the Artwork, Backdrop,
    /// Accent, title and artist when it changes them: over the previous ones,
    /// which stay beneath until the new ones cover them. A change early in a
    /// fade (before [`JOIN_FADE_BEFORE`]) joins it (Artwork that arrives
    /// just after [`ARTWORK_WAIT`] ran out, say), so the screen goes from
    /// the previous song to the new one in one fade rather than jumping to a
    /// half-finished one; a later change starts a fade of its own from what
    /// is shown. Text that stays the same and in its place, and an Artwork
    /// box that stays the same, do not fade. What joins a fade shows at once
    /// at the alpha the fade has got to; so does the Accent, which then
    /// heads for the new one from there: a step of less than
    /// [`JOIN_FADE_BEFORE`] of the way, which ends with the fade.
    fn change_look(self: &Rc<Self>, change: impl FnOnce()) {
        let window = &self.window;
        let fade_in = window.get_fade_in();
        let before = window.get_look();
        change();
        let after = window.get_look();
        if after == before {
            return;
        }
        let title_changes = after.title != before.title || after.title_place != before.title_place;
        let artist_changes =
            after.artist != before.artist || after.artist_place != before.artist_place;
        let artwork_changes = after.has_artwork != before.has_artwork
            || after.artwork_shown != before.artwork_shown
            || after.artwork != before.artwork;
        if fade_in < JOIN_FADE_BEFORE {
            window.set_title_fades(window.get_title_fades() || title_changes);
            window.set_artist_fades(window.get_artist_fades() || artist_changes);
            window.set_artwork_fades(window.get_artwork_fades() || artwork_changes);
        } else {
            window.set_previous(before);
            window.set_title_fades(title_changes);
            window.set_artist_fades(artist_changes);
            window.set_artwork_fades(artwork_changes);
            window.set_fades(window.get_fades().wrapping_add(1));
            let song_fade = window.global::<Motion>().get_song_fade();
            self.let_go_of_previous_after(Duration::from_millis(
                u64::try_from(song_fade).unwrap_or(0),
            ));
        }
    }

    /// Lets go of the previous look (and its images) once the fade that
    /// shows it has ended, `delay` from now or as soon after as it has.
    fn let_go_of_previous_after(self: &Rc<Self>, delay: Duration) {
        let weak = Rc::downgrade(self);
        // Restarts the timer when it is running already.
        self.fade_end.start(TimerMode::SingleShot, delay, move || {
            if let Some(state) = weak.upgrade() {
                if state.window.get_fading() {
                    state.let_go_of_previous_after(FADE_END_RECHECK);
                } else {
                    state.window.set_previous(Look::default());
                }
            }
        });
    }

    /// Shows the Artwork Now Playing names, with its Backdrop and Accent,
    /// once it is here: never another song's Artwork, and white on black
    /// until then. Artwork that cannot be had shows as none: no box, the
    /// text across the full width.
    fn show_artwork(&self) {
        let window = &self.window;
        let artworks = self.artworks.borrow();
        let shown = artworks.shown();
        window.set_has_artwork(matches!(shown, Shown::Drawn(_) | Shown::OnItsWay));
        match shown {
            Shown::Drawn(artwork) => {
                window.set_artwork(artwork.image.clone());
                window.set_backdrop(artwork.backdrop.clone());
                window.set_accent(artwork.accent);
                window.set_artwork_shown(true);
            }
            Shown::NoArtwork | Shown::OnItsWay | Shown::Unavailable => {
                window.set_artwork_shown(false);
                window.set_accent(Color::from_rgb_u8(255, 255, 255));
            }
        }
    }

    /// Shows the play/pause state, and the progress moving or not with it;
    /// whether anything plays changes with it
    /// ([`update_idle`](Self::update_idle)).
    fn show_play_pause(self: &Rc<Self>) {
        let shown = self.play_pause.borrow().shown();
        self.window.set_playing(shown == PlaybackState::Playing);
        self.update_idle();
        let now = self.now();
        if let Some(progress) = self.progress.borrow_mut().as_mut() {
            progress.show_playback(shown, now);
        }
        self.show_progress();
    }

    /// Takes in whether anything plays: the play/pause state shown is
    /// playing, and the Device is Connected, as what the computer last
    /// reported as playing may long have stopped otherwise. Playing ends the
    /// Clock that shows for nothing playing; a song shown that does not play
    /// starts the count towards it ([`IDLE_AFTER`]); nothing to show (no
    /// Media session) brings it at once ([`Activity`]). A song that waits
    /// for its Artwork after nothing has not shown yet, so the Clock stays
    /// until it does.
    fn update_idle(self: &Rc<Self>) {
        let playing =
            self.play_pause.borrow().shown() == PlaybackState::Playing && self.connected.get();
        let activity = match *self.on_screen.borrow() {
            OnScreen::Nothing { .. } => Activity::Nothing,
            OnScreen::Song { .. } | OnScreen::NotYet if playing => Activity::Playing,
            OnScreen::Song { .. } | OnScreen::NotYet => Activity::Paused,
        };
        let now = self.now();
        self.clock_screen.borrow_mut().activity(activity, now);
        self.backlight.playing(playing);
        self.show_screen();
    }

    /// Takes in the settings that affect the Device.
    fn report_settings(&self, settings: DeviceSettings) {
        self.backlight.set_settings(settings);
    }

    fn now(&self) -> Instant {
        (self.now_fn)()
    }

    /// Takes in the computer's Clock.
    fn report_clock(self: &Rc<Self>, clock: Clock) {
        let now = self.now();
        self.clock_screen.borrow_mut().take_in(clock, now);
        self.show_screen();
    }

    /// Tells the title and the artist whether they can be seen: the screen is
    /// lit and shows Now Playing. The one place that decides it, for starting
    /// a scroll and for stopping one.
    fn show_lines_seen(&self) {
        let seen = !self.window.get_screen_off() && !self.window.get_clock_shown();
        self.title_scroll.seen(seen);
        self.artist_scroll.seen(seen);
    }

    /// Shows the Clock screen or Now Playing ([`ClockScreen`]), the Clock as
    /// it is now, and keeps it so until [`ClockScreen::next_change`]: the
    /// minute turns on time while the Clock shows, and the Clock shows once
    /// nothing has played for [`IDLE_AFTER`].
    fn show_screen(self: &Rc<Self>) {
        let now = self.now();
        let clock_screen = self.clock_screen.borrow();
        let (face, next_change) = (clock_screen.face(now), clock_screen.next_change(now));
        drop(clock_screen);
        let window = &self.window;
        window.set_clock_shown(face.is_some());
        self.show_lines_seen();
        if let Some(face) = face {
            window.set_clock_time(face.time.into());
            window.set_clock_marker(face.marker.into());
            window.set_clock_date(face.date.into());
        }
        match next_change {
            Some(next_change) => {
                let weak = Rc::downgrade(self);
                // Restarts the timer when it is running already.
                self.clock_screen_timer.start(
                    TimerMode::SingleShot,
                    next_change.saturating_duration_since(now),
                    move || {
                        if let Some(state) = weak.upgrade() {
                            state.show_screen();
                        }
                    },
                );
            }
            None => self.clock_screen_timer.stop(),
        }
    }

    /// Takes in the progress of a new Now Playing with `playback`; `None`
    /// for none. A seek or toggle waiting for the player carries over only
    /// within the `same_song`. Call after the play/pause state has taken in
    /// `playback`.
    fn report_progress(
        &self,
        reported: Option<protocol::Progress>,
        playback: PlaybackState,
        same_song: bool,
    ) {
        let now = self.now();
        let shown = self.play_pause.borrow().shown();
        let mut progress = self.progress.borrow_mut();
        *progress = match (reported, progress.take()) {
            (None, _) => None,
            (Some(reported), Some(mut known)) if same_song => {
                known.report(reported, playback, shown, now);
                Some(known)
            }
            (Some(reported), _) => Some(Progress::new(reported, playback, shown, now)),
        };
    }

    /// Shows the progress as it is now, and keeps moving it on while
    /// playing.
    fn show_progress(self: &Rc<Self>) {
        let now = self.now();
        let progress = *self.progress.borrow();
        let window = &self.window;
        window.set_has_progress(progress.is_some());
        let Some(progress) = progress else {
            self.progress_tick.stop();
            return;
        };
        let (position, duration) = (progress.position(now), progress.duration());
        window.set_progress(position.as_secs_f32() / duration.as_secs_f32());
        window.set_position_text(clock_time(position).into());
        window.set_duration_text(clock_time(duration).into());
        window.set_can_seek(progress.can_seek());
        if !progress.moving(now) {
            self.progress_tick.stop();
        } else if !self.progress_tick.running() {
            let weak = Rc::downgrade(self);
            self.progress_tick
                .start(TimerMode::Repeated, PROGRESS_TICK, move || {
                    if let Some(state) = weak.upgrade() {
                        state.show_progress();
                    }
                });
        }
    }

    /// Shows `volume`. A change from a Volume known before shows the Volume
    /// indicator, whoever made it; the first report (after the Device app
    /// starts, say) does not.
    fn report_volume(self: &Rc<Self>, volume: Option<Volume>) {
        let before = self.volume.replace(volume);
        let window = &self.window;
        match volume {
            Some(volume) => {
                window.set_volume_level(i32::from(volume.level.get()));
                window.set_volume_muted(volume.muted);
                if before.is_some_and(|before| before != volume) {
                    self.show_volume_indicator();
                }
            }
            None => {
                window.set_volume_muted(false);
                window.set_volume_shown(false);
                self.volume_hold.stop();
            }
        }
    }

    /// Shows the Volume indicator, hiding it again after
    /// [`VOLUME_INDICATOR_HOLD`] unless shown again before.
    fn show_volume_indicator(self: &Rc<Self>) {
        self.window.set_volume_shown(true);
        let weak = Rc::downgrade(self);
        // Restarts the hold when it is running already.
        self.volume_hold
            .start(TimerMode::SingleShot, VOLUME_INDICATOR_HOLD, move || {
                if let Some(state) = weak.upgrade() {
                    state.window.set_volume_shown(false);
                }
            });
    }
}
