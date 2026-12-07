//! Seam 3 (Slint testing backend), with a fake clock: the Clock screen shows
//! at once when Now Playing has nothing to show (no Media session), after two
//! minutes in which a song shown has not played, or when the back button
//! chooses it, and only once the Device has the computer's Clock; it keeps
//! running after the connection drops.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_app::AppWindow;
use device_app::screen::{ARTWORK_WAIT, IDLE_AFTER, Screen};
use i_slint_backend_testing::ElementHandle;
use protocol::local::DaemonMessage;
use protocol::{Clock, DateText, HourCycle, InputAction, NowPlaying, PlaybackState, UtcOffset};
use slint::ComponentHandle;
use slint::platform::{Key, WindowEvent};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// 2026-11-24 13:05:30 UTC, a Tuesday.
const TUESDAY_13_05_30: Duration = Duration::from_secs(1_795_525_530);
/// 2026-11-24, in days since 1970-01-01.
const TUESDAY: i32 = 20_781;

const SECOND: Duration = Duration::from_secs(1);

/// A window with its screen on a fake clock.
struct Harness {
    window: AppWindow,
    screen: Screen,
    sent: Rc<RefCell<Vec<InputAction>>>,
    elapsed: Rc<Cell<Duration>>,
}

impl Harness {
    fn new() -> Self {
        device_app::fonts::install_repo_fonts().unwrap();
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let sent = Rc::new(RefCell::new(Vec::new()));
        let recorder = Rc::clone(&sent);
        let elapsed = Rc::new(Cell::new(Duration::ZERO));
        let start = Instant::now();
        let clock = Rc::clone(&elapsed);
        let screen = Screen::with_clock(
            &window,
            move |action| recorder.borrow_mut().push(action),
            move || start + clock.get(),
        );
        window.show().unwrap();
        Self {
            window,
            screen,
            sent,
            elapsed,
        }
    }

    /// Moves the fake clock and Slint's timers on by `duration`.
    fn advance(&self, duration: Duration) {
        self.elapsed.set(self.elapsed.get() + duration);
        i_slint_backend_testing::mock_elapsed_time(duration);
    }

    /// The Device is Connected, and the Tray app sends the computer's Clock
    /// at UTC+1 in 24 hours, with the dates of Tuesday and Wednesday.
    fn connect(&self) {
        self.connect_with(
            HourCycle::TwentyFour,
            UtcOffset::from_seconds(3600).unwrap(),
        );
    }

    fn connect_with(&self, hour_cycle: HourCycle, offset: UtcOffset) {
        self.screen.show(DaemonMessage::Connected(true));
        let dates = vec![
            DateText {
                day: TUESDAY,
                text: "Tuesday, November 24".to_owned(),
            },
            DateText {
                day: TUESDAY + 1,
                text: "Wednesday, November 25".to_owned(),
            },
        ];
        let clock = Clock::new(TUESDAY_13_05_30, offset, hour_cycle, dates).unwrap();
        self.screen.show(DaemonMessage::Clock(clock));
    }

    fn report(&self, playback: Option<PlaybackState>) {
        self.screen
            .show(DaemonMessage::NowPlaying(playback.map(|playback| {
                NowPlaying {
                    title: "Teardrop".to_owned(),
                    artist: "Massive Attack".to_owned(),
                    playback,
                    artwork: None,
                    progress: None,
                }
            })));
    }

    fn press_key(&self, text: impl Into<slint::SharedString>) {
        let text = text.into();
        let window = self.window.window();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
    }

    /// The Simulator's stand-in for the back button.
    fn press_back(&self) {
        self.press_key(Key::Escape);
    }

    /// The time the Clock screen shows; `None` while it does not show.
    fn clock(&self) -> Option<String> {
        ElementHandle::find_by_accessible_label(&self.window, "Clock")
            .next()
            .map(|clock| clock.accessible_value().unwrap_or_default().to_string())
    }

    fn shows(&self, text: &str) -> bool {
        ElementHandle::find_by_accessible_label(&self.window, text)
            .next()
            .is_some()
    }

    /// The song shown is paused for the two minutes, and the Clock shows.
    fn idle(&self) {
        self.report(Some(PlaybackState::Paused));
        self.advance(IDLE_AFTER);
        assert!(self.clock().is_some(), "no Clock after {IDLE_AFTER:?} idle");
    }
}

#[test]
fn with_no_media_session_the_clock_shows_at_once() {
    let harness = Harness::new();
    harness.connect();

    harness.report(None);

    assert_eq!(harness.clock().as_deref(), Some("14:05"));
}

#[test]
fn a_player_that_goes_away_while_playing_gives_way_to_the_clock_at_once() {
    let harness = Harness::new();
    harness.connect();
    harness.report(Some(PlaybackState::Playing));
    harness.advance(Duration::from_secs(600));
    assert_eq!(harness.clock(), None, "a Clock while playing");

    harness.report(None);

    // 13:05:30 UTC, 10 minutes on, at UTC+1.
    assert_eq!(harness.clock().as_deref(), Some("14:15"));
}

#[test]
fn a_song_left_paused_for_a_minute_gives_way_to_the_clock_at_once_when_its_player_goes_away() {
    let harness = Harness::new();
    harness.connect();
    harness.report(Some(PlaybackState::Paused));
    harness.advance(Duration::from_secs(60));
    assert_eq!(harness.clock(), None);

    harness.report(None);

    assert_eq!(harness.clock().as_deref(), Some("14:06"));
}

#[test]
fn a_media_session_appearing_brings_now_playing_back_for_two_minutes_while_paused() {
    let harness = Harness::new();
    harness.connect();
    harness.report(None);
    assert!(harness.clock().is_some());

    harness.report(Some(PlaybackState::Paused));
    // A new song waits for its own Artwork, at most this long, before it
    // shows; the Clock stays until then, so the screen never goes black.
    harness.advance(ARTWORK_WAIT);
    assert_eq!(harness.clock(), None);
    assert!(harness.shows("Teardrop"));

    // The two minutes count from when the song shows.
    harness.advance(IDLE_AFTER - SECOND);
    assert_eq!(harness.clock(), None);
    harness.advance(SECOND);
    assert_eq!(harness.clock().as_deref(), Some("14:07"));
}

#[test]
fn a_media_session_that_plays_brings_now_playing_back_for_good() {
    let harness = Harness::new();
    harness.connect();
    harness.report(None);

    harness.report(Some(PlaybackState::Playing));
    harness.advance(ARTWORK_WAIT);
    assert_eq!(harness.clock(), None);
    assert!(harness.shows("Teardrop"));

    harness.advance(Duration::from_secs(600));
    assert_eq!(harness.clock(), None);
}

#[test]
fn a_dial_press_with_no_media_session_leaves_the_clock() {
    let harness = Harness::new();
    harness.connect();
    harness.report(None);

    harness.press_key(Key::Return);

    // Sent all the same: the computer decides whether anything plays.
    assert_eq!(harness.sent.take(), [InputAction::PlayPause]);
    assert!(
        harness.clock().is_some(),
        "nothing to show, yet the Clock went"
    );
}

#[test]
fn with_no_media_session_the_back_button_switches_between_the_clock_and_now_playing() {
    let harness = Harness::new();
    harness.connect();
    harness.report(None);
    assert_eq!(harness.clock().as_deref(), Some("14:05"));

    harness.press_back();
    assert_eq!(harness.clock(), None);
    assert_eq!(harness.sent.take(), []);

    harness.press_back();
    assert_eq!(harness.clock().as_deref(), Some("14:05"));
}

#[test]
fn leaving_the_clock_for_no_media_session_with_the_back_button_counts_two_minutes() {
    let harness = Harness::new();
    harness.connect();
    harness.report(None);

    harness.press_back();
    harness.advance(IDLE_AFTER - SECOND);
    assert_eq!(harness.clock(), None);
    // Nothing reported again (a new connection, say) changes nothing.
    harness.report(None);
    assert_eq!(harness.clock(), None);

    harness.advance(SECOND);
    assert_eq!(harness.clock().as_deref(), Some("14:07"));
}

#[test]
fn with_no_media_session_the_clock_shows_as_soon_as_the_device_is_connected() {
    let harness = Harness::new();
    harness.report(None);
    assert_eq!(harness.clock(), None);

    harness.connect();

    assert_eq!(harness.clock().as_deref(), Some("14:05"));
}

#[test]
fn before_any_now_playing_arrives_the_clock_waits_the_two_minutes() {
    let harness = Harness::new();
    harness.connect();

    harness.advance(IDLE_AFTER - SECOND);
    assert_eq!(harness.clock(), None);
    harness.advance(SECOND);
    assert!(harness.clock().is_some());
}

#[test]
fn a_song_paused_for_two_minutes_counts_as_nothing_played() {
    let harness = Harness::new();
    harness.connect();
    harness.report(Some(PlaybackState::Paused));

    harness.advance(IDLE_AFTER - SECOND);
    assert_eq!(harness.clock(), None);
    harness.advance(SECOND);

    assert_eq!(harness.clock().as_deref(), Some("14:07"));
    assert!(
        !harness.shows("Teardrop"),
        "Now Playing shows under the Clock"
    );
}

#[test]
fn the_idle_clock_gives_way_to_now_playing_when_something_plays() {
    let harness = Harness::new();
    harness.connect();
    harness.report(Some(PlaybackState::Paused));
    harness.advance(IDLE_AFTER);
    assert!(harness.clock().is_some());

    harness.report(Some(PlaybackState::Playing));

    assert_eq!(harness.clock(), None);
    assert!(harness.shows("Teardrop"));
}

#[test]
fn a_dial_press_on_the_idle_clock_plays_and_shows_now_playing_at_once() {
    let harness = Harness::new();
    harness.connect();
    harness.report(Some(PlaybackState::Paused));
    harness.advance(IDLE_AFTER);

    harness.press_key(Key::Return);

    assert_eq!(harness.sent.take(), [InputAction::PlayPause]);
    assert_eq!(harness.clock(), None);
}

#[test]
fn the_back_button_switches_between_now_playing_and_the_clock() {
    let harness = Harness::new();
    harness.connect();
    harness.report(Some(PlaybackState::Playing));

    harness.press_back();
    assert_eq!(harness.clock().as_deref(), Some("14:05"));
    // The back button acts on the Device only.
    assert_eq!(harness.sent.take(), []);

    harness.press_back();
    assert_eq!(harness.clock(), None);
    assert!(harness.shows("Teardrop"));
}

#[test]
fn a_clock_chosen_with_the_back_button_stays_while_songs_play() {
    let harness = Harness::new();
    harness.connect();
    harness.report(Some(PlaybackState::Playing));
    harness.press_back();

    harness.report(Some(PlaybackState::Paused));
    harness.report(Some(PlaybackState::Playing));
    harness.advance(Duration::from_secs(600));

    assert_eq!(harness.clock().as_deref(), Some("14:15"));
}

#[test]
fn leaving_the_idle_clock_with_the_back_button_counts_two_minutes_again() {
    let harness = Harness::new();
    harness.connect();
    harness.idle();

    harness.press_back();
    assert_eq!(harness.clock(), None);
    harness.advance(IDLE_AFTER - SECOND);
    assert_eq!(harness.clock(), None);

    harness.advance(SECOND);
    assert!(harness.clock().is_some());
}

#[test]
fn there_is_no_clock_before_the_device_has_been_connected() {
    let harness = Harness::new();
    harness.report(None);
    harness.advance(IDLE_AFTER * 3);
    assert_eq!(harness.clock(), None);

    harness.press_back();
    assert_eq!(harness.clock(), None);

    // Connected, but no Clock yet: still none.
    harness.screen.show(DaemonMessage::Connected(true));
    harness.press_back();
    assert_eq!(harness.clock(), None);
}

#[test]
fn the_clock_keeps_running_when_the_connection_drops() {
    let harness = Harness::new();
    harness.connect();
    harness.idle();
    assert_eq!(harness.clock().as_deref(), Some("14:07"));

    harness.screen.show(DaemonMessage::Connected(false));
    assert!(harness.shows("Not connected"));
    harness.advance(Duration::from_secs(60 * 60));

    assert_eq!(harness.clock().as_deref(), Some("15:07"));
    assert!(harness.shows("Not connected"));
}

#[test]
fn a_song_left_playing_when_the_connection_drops_gives_way_to_the_clock_after_two_minutes() {
    let harness = Harness::new();
    harness.connect();
    harness.report(Some(PlaybackState::Playing));

    // The last word from the computer was "playing"; no one knows any more.
    harness.screen.show(DaemonMessage::Connected(false));
    harness.advance(IDLE_AFTER - SECOND);
    assert_eq!(harness.clock(), None);
    harness.advance(SECOND);
    assert_eq!(harness.clock().as_deref(), Some("14:07"));

    // Back, and still playing: Now Playing again.
    harness.screen.show(DaemonMessage::Connected(true));
    harness.report(Some(PlaybackState::Playing));
    assert_eq!(harness.clock(), None);
}

#[test]
fn the_minute_turns_on_time() {
    let harness = Harness::new();
    harness.connect();
    harness.press_back();
    assert_eq!(harness.clock().as_deref(), Some("14:05"));

    harness.advance(Duration::from_secs(29));
    assert_eq!(harness.clock().as_deref(), Some("14:05"));
    harness.advance(SECOND);
    assert_eq!(harness.clock().as_deref(), Some("14:06"));
}

#[test]
fn twenty_four_hours_pad_the_hour_and_twelve_hours_add_the_computers_marker() {
    let harness = Harness::new();
    let early = UtcOffset::from_seconds(-6 * 3600).unwrap();
    harness.connect_with(HourCycle::TwentyFour, early);
    harness.press_back();
    assert_eq!(harness.clock().as_deref(), Some("07:05"));

    let twelve = HourCycle::Twelve {
        am: "vorm.".to_owned(),
        pm: "nachm.".to_owned(),
    };
    harness.connect_with(twelve.clone(), UtcOffset::UTC);
    assert_eq!(harness.clock().as_deref(), Some("1:05"));
    assert!(harness.shows("nachm."));

    harness.connect_with(twelve, UtcOffset::from_seconds(-13 * 3600).unwrap());
    assert_eq!(harness.clock().as_deref(), Some("12:05"));
    assert!(harness.shows("vorm."));
}

#[test]
fn the_date_is_the_computers_text_for_the_day_shown() {
    let harness = Harness::new();
    harness.connect();
    harness.press_back();
    assert!(harness.shows("Tuesday, November 24"));

    // 14:05:30 at UTC+1; Wednesday begins 9 h 54 min 30 s later.
    harness.advance(Duration::from_secs(9 * 3600 + 54 * 60 + 30));
    assert_eq!(harness.clock().as_deref(), Some("00:00"));
    assert!(harness.shows("Wednesday, November 25"));

    // Thursday: the computer wrote no date for it.
    harness.advance(Duration::from_secs(24 * 3600));
    assert_eq!(harness.clock().as_deref(), Some("00:00"));
    assert!(!harness.shows("Wednesday, November 25"));
}
