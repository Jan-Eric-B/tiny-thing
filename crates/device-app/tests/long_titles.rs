//! Seam 3 (Slint testing backend), with a mocked clock: a title or artist too
//! wide for its line is cut with an ellipsis, scrolls once to its end shortly
//! after a song change, and rests at its start again, cut. A tap on it
//! scrolls it once more. Nothing is drawn while it rests, and a title that
//! fits never moves.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_app::AppWindow;
use device_app::screen::{SCROLL_END_HOLD, SCROLL_START_DELAY, Screen};
use i_slint_backend_testing::ElementHandle;
use protocol::local::DaemonMessage;
use protocol::{
    Clock, DeviceSettings, HourCycle, InputAction, NowPlaying, PlaybackState, ScreenOff,
    ScreenOffDelay, UtcOffset,
};
use slint::ComponentHandle;
use slint::platform::{Key, WindowEvent};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

const SECOND: Duration = Duration::from_secs(1);
const MILLISECOND: Duration = Duration::from_millis(1);
/// One frame at 60 frames a second, about.
const FRAME: Duration = Duration::from_millis(17);

/// How long `play` lets time pass after the song change, for its fade.
const SETTLE: Duration = Duration::from_millis(300);

/// Far wider than the line, whatever the font.
fn long_latin(word: &str) -> String {
    format!("{word} ").repeat(40)
}

fn long_cjk(text: &str) -> String {
    text.repeat(30)
}

struct Harness {
    window: AppWindow,
    screen: Screen,
    sent: Rc<RefCell<Vec<InputAction>>>,
    /// The fake clock the screen moves on by, kept with Slint's.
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
        screen.show(DaemonMessage::Connected(true));
        let harness = Self {
            window,
            screen,
            sent,
            elapsed,
        };
        harness.draw();
        harness
    }

    /// Lets `duration` pass, then draws a frame: drawing is what reads the
    /// lines' places, which an animation moves from the place they were last
    /// drawn at.
    fn advance(&self, duration: Duration) {
        self.elapsed.set(self.elapsed.get() + duration);
        i_slint_backend_testing::mock_elapsed_time(duration);
        self.draw();
    }

    fn draw(&self) {
        let _ = (
            self.window.get_title_offset(),
            self.window.get_artist_offset(),
        );
    }

    /// Plays a song, and lets the fade it comes with end.
    fn play(&self, title: &str, artist: &str) {
        self.screen.show(DaemonMessage::NowPlaying(Some(NowPlaying {
            title: title.to_owned(),
            artist: artist.to_owned(),
            playback: PlaybackState::Playing,
            artwork: None,
            progress: None,
        })));
        self.advance(SETTLE);
    }

    fn title_scrolling(&self) -> bool {
        self.window.get_title_scrolling()
    }

    fn artist_scrolling(&self) -> bool {
        self.window.get_artist_scrolling()
    }

    /// How long the title's scroll takes; zero when it fits.
    fn title_scroll_time(&self) -> Duration {
        Duration::from_millis(u64::try_from(self.window.get_title_scroll_time()).unwrap())
    }

    fn artist_scroll_time(&self) -> Duration {
        Duration::from_millis(u64::try_from(self.window.get_artist_scroll_time()).unwrap())
    }

    /// How far the title is moved from its start, in pixels.
    fn title_offset(&self) -> f32 {
        self.window.get_title_offset()
    }

    /// Whether the window is asking to be drawn again.
    fn animating(&self) -> bool {
        self.window.window().has_active_animations()
    }

    /// Lets time pass from a song change through the whole of the title's
    /// scroll and its rest at the end. Returns how far it was moved at its
    /// end, in pixels.
    fn let_the_title_scroll_once(&self) -> f32 {
        self.advance(SCROLL_START_DELAY);
        assert!(self.title_scrolling(), "the title does not scroll");
        self.advance(self.title_scroll_time());
        let end = self.title_offset();
        self.advance(SCROLL_END_HOLD);
        end
    }

    /// Gives the Device the computer's Clock, without which the Clock screen
    /// never shows, and switches to it with the back button.
    fn show_the_clock(&self) {
        let clock = Clock::new(
            Duration::from_secs(1_795_525_530),
            UtcOffset::from_seconds(0).unwrap(),
            HourCycle::TwentyFour,
            Vec::new(),
        )
        .unwrap();
        self.screen.show(DaemonMessage::Clock(clock));
        self.press_key(Key::Escape);
        assert!(self.window.get_clock_shown(), "the Clock does not show");
    }

    /// Whether the title is back at its start, does not scroll, and a frame
    /// later (when Slint notices an animation has ended) asks for no more.
    fn title_rests(&self) -> bool {
        let at_start = !self.title_scrolling() && self.title_offset() == 0.0;
        self.advance(FRAME);
        at_start && !self.animating()
    }

    fn tap(&self, id: &str) {
        ElementHandle::find_by_element_id(&self.window, &format!("AppWindow::{id}"))
            .next()
            .unwrap_or_else(|| panic!("no {id:?} shown"))
            .mock_single_click(slint::platform::PointerEventButton::Left);
    }

    fn press_key(&self, text: impl Into<slint::SharedString>) {
        let text = text.into();
        let window = self.window.window();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
    }
}

#[test]
fn a_title_and_an_artist_that_fit_never_scroll_nor_get_an_ellipsis() {
    let harness = Harness::new();
    harness.play("Teardrop", "Massive Attack");

    harness.advance(60 * SECOND);

    assert_eq!(harness.title_scroll_time(), Duration::ZERO);
    assert_eq!(harness.artist_scroll_time(), Duration::ZERO);
    assert!(!harness.title_scrolling() && !harness.artist_scrolling());
    assert!(!harness.window.get_title_elided() && !harness.window.get_artist_elided());
    assert!(!harness.animating());
}

#[test]
fn the_lines_of_a_title_that_fits_fill_the_width_beside_the_text_as_before() {
    let harness = Harness::new();
    harness.play("Teardrop", "Massive Attack");

    // The 800 pixel screen less 48 pixels of margin on each side, with no
    // Artwork.
    for id in ["title-text", "artist-text"] {
        let element =
            ElementHandle::find_by_element_id(&harness.window, &format!("AppWindow::{id}"))
                .next()
                .unwrap();
        assert_eq!(element.size().width, 704.0, "{id}");
        assert_eq!(element.absolute_position().x, 48.0, "{id}");
    }
}

#[test]
fn a_long_latin_title_waits_then_scrolls_once_and_rests_with_an_ellipsis() {
    let harness = Harness::new();
    harness.play(&long_latin("Teardrop"), "Massive Attack");
    assert!(
        harness.window.get_title_elided(),
        "no ellipsis at the start"
    );

    // It rests at its start for a moment first.
    harness.advance(SCROLL_START_DELAY - SETTLE - MILLISECOND);
    assert!(!harness.title_scrolling());
    harness.advance(MILLISECOND);
    assert!(harness.title_scrolling(), "it did not start");
    assert!(
        !harness.window.get_title_elided(),
        "no ellipsis while it scrolls"
    );

    // Half way through it is half way along.
    let time = harness.title_scroll_time();
    assert!(time > Duration::ZERO);
    harness.advance(time / 2);
    assert!(harness.animating(), "a scroll that draws nothing");
    let halfway = harness.title_offset();
    harness.advance(time / 2);
    let end = harness.title_offset();
    assert!(halfway > 0.0 && halfway < end, "{halfway} then {end}");
    assert!(
        (halfway - end / 2.0).abs() < end * 0.05,
        "{halfway} is not half of {end}"
    );

    // It rests at the end for a moment, then goes back to its start, cut.
    harness.advance(SCROLL_END_HOLD);
    assert!(!harness.title_scrolling());
    assert_eq!(harness.title_offset(), 0.0);
    assert!(harness.window.get_title_elided());
    // Once is all: nothing moves, and nothing asks for a redraw, from here on.
    harness.advance(SECOND);
    assert!(!harness.animating());
    harness.advance(120 * SECOND);
    assert!(!harness.title_scrolling());
    assert!(!harness.animating());
}

#[test]
fn a_long_title_without_spaces_scrolls_and_rests_the_same_way() {
    let harness = Harness::new();
    harness.play(&long_cjk("夜に駆ける"), "YOASOBI");
    assert!(harness.window.get_title_elided());

    let end = harness.let_the_title_scroll_once();

    // It moved by the whole of what does not fit, at 100 pixels a second.
    let time = harness.title_scroll_time();
    assert!(time > Duration::ZERO);
    let expected = time.as_secs_f32() * 100.0;
    assert!((end - expected).abs() < 2.0, "{end} rather than {expected}");

    assert!(!harness.title_scrolling());
    assert_eq!(harness.title_offset(), 0.0);
    assert!(harness.window.get_title_elided());
    assert!(!harness.animating());
}

#[test]
fn a_long_title_in_chinese_is_cut_too() {
    let harness = Harness::new();
    harness.play(&long_cjk("我的歌"), "Artist");

    assert!(harness.window.get_title_elided());
}

#[test]
fn a_long_title_in_korean_is_cut_too() {
    let harness = Harness::new();
    harness.play(&long_cjk("사랑해요"), "Artist");

    assert!(harness.window.get_title_elided());
}

#[test]
fn a_long_artist_scrolls_once_as_well_and_a_short_title_beside_it_stays() {
    let harness = Harness::new();
    harness.play("Teardrop", &long_latin("Massive Attack"));

    harness.advance(SCROLL_START_DELAY);

    assert!(harness.artist_scrolling());
    assert!(!harness.title_scrolling());
    harness.advance(harness.artist_scroll_time() + SCROLL_END_HOLD);
    assert!(!harness.artist_scrolling());
    assert!(!harness.animating());
}

#[test]
fn a_tap_on_the_title_scrolls_it_once_more() {
    let harness = Harness::new();
    harness.play(&long_latin("Teardrop"), "Massive Attack");
    harness.let_the_title_scroll_once();
    assert!(!harness.title_scrolling());

    harness.tap("title-text");

    assert!(harness.title_scrolling(), "the tap did not scroll it");
    harness.advance(harness.title_scroll_time() + SCROLL_END_HOLD);
    assert!(!harness.title_scrolling());
    assert_eq!(harness.title_offset(), 0.0);
    assert!(!harness.animating());
    // The tap is not a control: nothing goes to the Tray app.
    assert_eq!(harness.sent.take(), []);
}

#[test]
fn a_tap_on_the_artist_scrolls_the_artist_once_more() {
    let harness = Harness::new();
    harness.play("Teardrop", &long_latin("Massive Attack"));
    harness.advance(SCROLL_START_DELAY);
    harness.advance(harness.artist_scroll_time() + SCROLL_END_HOLD);
    assert!(!harness.artist_scrolling());

    harness.tap("artist-text");

    assert!(harness.artist_scrolling());
    assert!(!harness.title_scrolling());
}

#[test]
fn a_tap_before_the_wait_is_over_scrolls_at_once() {
    let harness = Harness::new();
    harness.play(&long_latin("Teardrop"), "Massive Attack");
    assert!(!harness.title_scrolling());

    harness.tap("title-text");

    assert!(harness.title_scrolling());
}

#[test]
fn a_tap_while_it_scrolls_leaves_the_scroll_alone() {
    let harness = Harness::new();
    harness.play(&long_latin("Teardrop"), "Massive Attack");
    harness.advance(SCROLL_START_DELAY);
    let time = harness.title_scroll_time();
    harness.advance(time / 2);
    let before = harness.title_offset();

    harness.tap("title-text");

    // It carried on (the tap takes 50 ms, a few pixels) rather than starting
    // over, and it still ends when it would have.
    assert!(harness.title_scrolling());
    let after = harness.title_offset();
    assert!(
        after >= before && after < before + 10.0,
        "{before} then {after}"
    );
    harness.advance(time / 2 + SCROLL_END_HOLD);
    assert!(!harness.title_scrolling());
}

#[test]
fn a_tap_on_a_title_that_fits_does_nothing() {
    let harness = Harness::new();
    harness.play("Teardrop", "Massive Attack");

    harness.tap("title-text");

    assert!(!harness.title_scrolling());
    assert!(!harness.animating());
}

#[test]
fn a_tap_on_a_dark_screen_only_wakes_it() {
    let harness = Harness::new();
    harness.play(&long_latin("Teardrop"), "Massive Attack");
    harness.let_the_title_scroll_once();
    harness.press_key("4");
    assert!(harness.window.get_screen_off());

    harness.tap("title-text");

    assert!(!harness.window.get_screen_off(), "the tap did not wake it");
    assert!(!harness.title_scrolling(), "the tap scrolled it as well");
    // The next tap does.
    harness.tap("title-text");
    assert!(harness.title_scrolling());
}

#[test]
fn a_song_change_during_a_scroll_starts_over_with_the_new_title() {
    let harness = Harness::new();
    harness.play(&long_latin("Teardrop"), "Massive Attack");
    harness.advance(SCROLL_START_DELAY);
    harness.advance(harness.title_scroll_time() / 2);
    assert!(harness.title_offset() > 0.0);

    harness.play(&long_latin("Angel"), "Massive Attack");

    assert!(!harness.title_scrolling());
    assert_eq!(harness.title_offset(), 0.0);
    assert!(harness.window.get_title_elided());
    // The wait begins again, and the new title scrolls a whole time.
    harness.advance(SCROLL_START_DELAY - MILLISECOND);
    assert!(!harness.title_scrolling());
    harness.advance(MILLISECOND);
    assert!(harness.title_scrolling());
    harness.advance(harness.title_scroll_time() / 2);
    assert!(harness.title_offset() > 0.0);
    harness.advance(harness.title_scroll_time() / 2 + SCROLL_END_HOLD);
    assert!(!harness.title_scrolling());
}

#[test]
fn a_song_change_to_a_short_title_ends_the_scroll_and_nothing_scrolls_again() {
    let harness = Harness::new();
    harness.play(&long_latin("Teardrop"), "Massive Attack");
    harness.advance(SCROLL_START_DELAY);
    assert!(harness.title_scrolling());

    harness.play("Angel", "Massive Attack");
    harness.advance(60 * SECOND);

    assert!(!harness.title_scrolling());
    assert!(!harness.animating());
}

#[test]
fn the_same_song_reported_again_does_not_start_its_scroll_over() {
    let harness = Harness::new();
    harness.play(&long_latin("Teardrop"), "Massive Attack");
    harness.advance(SCROLL_START_DELAY);
    harness.advance(harness.title_scroll_time() / 2);
    let before = harness.title_offset();

    // The player reports where it is in the song, as it does now and then.
    harness.play(&long_latin("Teardrop"), "Massive Attack");

    assert!(harness.title_scrolling());
    assert!(harness.title_offset() >= before);
}

#[test]
fn a_song_change_while_the_screen_is_dark_does_not_scroll() {
    let harness = Harness::new();
    harness.play("Teardrop", "Massive Attack");
    harness.press_key("4");
    assert!(harness.window.get_screen_off());

    harness.play(&long_latin("Angel"), "Massive Attack");
    harness.advance(SCROLL_START_DELAY + SECOND);

    assert!(!harness.title_scrolling());
    assert!(!harness.animating());
}

#[test]
fn a_dial_turn_while_a_title_scrolls_does_not_disturb_it() {
    let harness = Harness::new();
    harness.play(&long_latin("Teardrop"), "Massive Attack");
    harness.advance(SCROLL_START_DELAY);

    harness.press_key(Key::RightArrow);

    assert!(harness.title_scrolling());
}

#[test]
fn a_song_change_while_the_clock_is_shown_does_not_scroll_the_hidden_title() {
    let harness = Harness::new();
    harness.play("Teardrop", "Massive Attack");
    harness.show_the_clock();

    harness.play(&long_latin("Angel"), "Massive Attack");
    harness.advance(SCROLL_START_DELAY + SECOND);

    assert!(!harness.title_scrolling());
}

#[test]
fn button_4_during_a_scroll_stops_it() {
    let harness = Harness::new();
    harness.play(&long_latin("Teardrop"), "Massive Attack");
    harness.advance(SCROLL_START_DELAY);
    harness.advance(harness.title_scroll_time() / 2);

    harness.press_key("4");

    assert!(harness.window.get_screen_off());
    assert!(harness.title_rests());
}

#[test]
fn going_to_the_clock_during_a_scroll_stops_it() {
    let harness = Harness::new();
    harness.play(&long_latin("Teardrop"), "Massive Attack");
    harness.advance(SCROLL_START_DELAY);
    harness.advance(harness.title_scroll_time() / 2);

    harness.show_the_clock();

    assert!(harness.title_rests());
}

#[test]
fn the_screen_going_off_by_itself_during_a_scroll_stops_it() {
    let harness = Harness::new();
    harness.play("Teardrop", "Massive Attack");
    harness.screen.show(DaemonMessage::Settings(DeviceSettings {
        screen_off: ScreenOff {
            enabled: true,
            after: ScreenOffDelay::new(5).unwrap(),
        },
        ..DeviceSettings::default()
    }));
    harness.screen.show(DaemonMessage::Connected(false));
    // A new title while not Connected is no activity: the screen still goes
    // off five minutes after the connection ended, in the middle of the scroll.
    harness.advance(5 * 60 * SECOND - SCROLL_START_DELAY - 2 * SECOND);
    harness.play(&long_latin("Angel"), "Massive Attack");
    harness.advance(SCROLL_START_DELAY);
    assert!(harness.title_scrolling(), "it did not start");

    harness.advance(3 * SECOND);

    assert!(harness.window.get_screen_off(), "the screen did not go off");
    assert!(harness.title_rests());
}

#[test]
fn a_long_title_that_came_while_the_screen_was_dark_scrolls_once_it_is_seen() {
    let harness = Harness::new();
    harness.play("Teardrop", "Massive Attack");
    harness.press_key("4");
    harness.play(&long_latin("Angel"), "Massive Attack");
    harness.advance(60 * SECOND);

    // The input that wakes the screen only wakes it; the title then waits as
    // after a song change, and scrolls once.
    harness.press_key("1");
    assert!(!harness.title_scrolling());
    harness.advance(SCROLL_START_DELAY - MILLISECOND);
    assert!(!harness.title_scrolling());
    harness.advance(MILLISECOND);
    assert!(harness.title_scrolling(), "it did not scroll once seen");
    harness.advance(harness.title_scroll_time() + SCROLL_END_HOLD);
    assert!(harness.title_rests());
    assert_eq!(harness.sent.take(), []);
}

#[test]
fn a_long_title_that_came_while_the_clock_showed_scrolls_once_now_playing_shows() {
    let harness = Harness::new();
    harness.play("Teardrop", "Massive Attack");
    harness.show_the_clock();
    harness.play(&long_latin("Angel"), "Massive Attack");
    harness.advance(SCROLL_START_DELAY + SECOND);

    harness.press_key(Key::Escape);
    assert!(!harness.window.get_clock_shown());
    harness.advance(SCROLL_START_DELAY);

    assert!(harness.title_scrolling(), "it did not scroll once seen");
}

#[test]
fn a_title_that_scrolled_already_does_not_scroll_again_when_seen_again() {
    let harness = Harness::new();
    harness.play(&long_latin("Teardrop"), "Massive Attack");
    harness.let_the_title_scroll_once();
    harness.press_key("4");
    harness.press_key("1");

    harness.advance(SCROLL_START_DELAY + SECOND);

    assert!(harness.title_rests());
}
