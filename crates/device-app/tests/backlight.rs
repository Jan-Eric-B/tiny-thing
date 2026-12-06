//! Seam 3 (Slint testing backend), with a fake clock: the Device app decides how
//! bright the screen is. Dim when idle and screen off when not Connected both
//! start off; when on, the screen dims once nothing plays and nobody has
//! touched the Device for the delay, and goes off once the Device has not been
//! Connected for its delay. Input, a song starting, a new Connected or new
//! settings bring it back. The Simulator shows the backlight with a black
//! overlay, and the Device app tells the Device daemon what it chose.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_app::AppWindow;
use device_app::screen::Screen;
use i_slint_backend_testing::ElementHandle;
use protocol::local::DaemonMessage;
use protocol::{
    Backlight, Brightness, DeviceSettings, DimDelay, DimWhenIdle, InputAction, NowPlaying,
    PlaybackState, ScreenOff, ScreenOffDelay,
};
use slint::ComponentHandle;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

const SECOND: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_secs(60);

fn on(percent: u8) -> Backlight {
    Backlight::On(brightness(percent))
}

fn brightness(percent: u8) -> Brightness {
    Brightness::new(percent).unwrap()
}

/// Dim when idle on, after `minutes`, down to `dim` percent, at `normal`
/// percent otherwise; screen off stays off.
fn dimming(normal: u8, minutes: u16, dim: u8) -> DeviceSettings {
    DeviceSettings {
        brightness: brightness(normal),
        dim_when_idle: DimWhenIdle {
            enabled: true,
            after: DimDelay::new(minutes).unwrap(),
            brightness: brightness(dim),
        },
        ..DeviceSettings::default()
    }
}

/// Screen off when not Connected on, after `minutes`; dimming stays off.
fn going_off(minutes: u16) -> DeviceSettings {
    DeviceSettings {
        screen_off: ScreenOff {
            enabled: true,
            after: ScreenOffDelay::new(minutes).unwrap(),
        },
        ..DeviceSettings::default()
    }
}

/// A window with its screen on a fake clock.
struct Harness {
    window: AppWindow,
    screen: Screen,
    backlight: watch::Receiver<Backlight>,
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
            backlight: screen.backlight(),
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

    /// The Tray app connects and sends `settings`.
    fn connect_with(&self, settings: DeviceSettings) {
        self.screen.show(DaemonMessage::Connected(true));
        self.screen.show(DaemonMessage::Settings(settings));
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

    /// A touch on the screen's top left corner, where nothing is.
    fn tap_the_corner(&self) {
        let window = self.window.window();
        let position = slint::LogicalPosition::new(4.0, 4.0);
        window.dispatch_event(WindowEvent::PointerMoved { position });
        window.dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        window.dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
    }

    /// What the Device app tells the Device daemon the backlight is.
    fn backlight(&self) -> Backlight {
        *self.backlight.borrow()
    }

    /// What the Simulator's overlay says: the brightness in percent, or
    /// `off`.
    fn overlay(&self) -> String {
        ElementHandle::find_by_accessible_label(&self.window, "Brightness")
            .next()
            .expect("no brightness overlay")
            .accessible_value()
            .unwrap_or_default()
            .to_string()
    }
}

#[test]
fn the_screen_starts_at_full_brightness() {
    let harness = Harness::new();

    assert_eq!(harness.backlight(), on(100));
    assert_eq!(harness.overlay(), "100");
}

#[test]
fn brightness_set_on_the_computer_sets_the_backlight_and_the_simulators_overlay() {
    let harness = Harness::new();
    harness.connect_with(DeviceSettings {
        brightness: brightness(60),
        ..DeviceSettings::default()
    });

    assert_eq!(harness.backlight(), on(60));
    assert_eq!(harness.overlay(), "60");
}

#[test]
fn both_rules_are_off_by_default() {
    let harness = Harness::new();
    harness.connect_with(DeviceSettings::default());
    harness.report(None);

    // Idle with the Clock for a day, then not Connected for a day.
    harness.advance(24 * 60 * MINUTE);
    assert_eq!(harness.backlight(), on(100));
    harness.screen.show(DaemonMessage::Connected(false));
    harness.advance(24 * 60 * MINUTE);

    assert_eq!(harness.backlight(), on(100));
}

#[test]
fn before_the_device_has_any_settings_the_rules_are_off() {
    let harness = Harness::new();

    // Never Connected, never any settings.
    harness.advance(24 * 60 * MINUTE);

    assert_eq!(harness.backlight(), on(100));
}

#[test]
fn the_screen_dims_after_the_delay_with_nothing_playing_and_no_input() {
    let harness = Harness::new();
    harness.connect_with(dimming(100, 5, 20));
    harness.report(None);

    harness.advance(5 * MINUTE - SECOND);
    assert_eq!(harness.backlight(), on(100));
    harness.advance(SECOND);

    assert_eq!(harness.backlight(), on(20));
    assert_eq!(harness.overlay(), "20");
}

#[test]
fn a_paused_song_counts_as_nothing_playing() {
    let harness = Harness::new();
    harness.connect_with(dimming(100, 5, 20));
    harness.report(Some(PlaybackState::Paused));

    harness.advance(5 * MINUTE);

    assert_eq!(harness.backlight(), on(20));
}

#[test]
fn the_screen_does_not_dim_while_something_plays() {
    let harness = Harness::new();
    harness.connect_with(dimming(100, 5, 20));
    harness.report(Some(PlaybackState::Playing));

    harness.advance(60 * MINUTE);

    assert_eq!(harness.backlight(), on(100));
}

#[test]
fn the_delay_counts_from_the_moment_the_music_stops() {
    let harness = Harness::new();
    harness.connect_with(dimming(100, 5, 20));
    harness.report(Some(PlaybackState::Playing));
    harness.advance(60 * MINUTE);

    harness.report(Some(PlaybackState::Paused));
    harness.advance(5 * MINUTE - SECOND);
    assert_eq!(harness.backlight(), on(100));
    harness.advance(SECOND);

    assert_eq!(harness.backlight(), on(20));
}

#[test]
fn input_wakes_a_dimmed_screen_and_the_delay_starts_again() {
    let harness = Harness::new();
    harness.connect_with(dimming(100, 5, 20));
    harness.report(None);
    harness.advance(5 * MINUTE);
    assert_eq!(harness.backlight(), on(20));

    // The dial.
    harness.press_key(Key::RightArrow);
    assert_eq!(harness.backlight(), on(100));

    harness.advance(5 * MINUTE - SECOND);
    assert_eq!(harness.backlight(), on(100));
    harness.advance(SECOND);
    assert_eq!(harness.backlight(), on(20));
}

/// A dimmed screen that `input` wakes.
fn input_wakes_a_dimmed_screen(input: impl Fn(&Harness)) {
    let harness = Harness::new();
    harness.connect_with(dimming(100, 5, 20));
    harness.report(None);
    harness.advance(5 * MINUTE);
    assert_eq!(harness.backlight(), on(20), "not dimmed before the input");

    input(&harness);

    assert_eq!(harness.backlight(), on(100));
}

#[test]
fn a_button_wakes_a_dimmed_screen() {
    input_wakes_a_dimmed_screen(|harness| harness.press_key("3"));
}

#[test]
fn the_dial_press_wakes_a_dimmed_screen() {
    input_wakes_a_dimmed_screen(|harness| harness.press_key(Key::Return));
}

#[test]
fn the_back_button_wakes_a_dimmed_screen() {
    input_wakes_a_dimmed_screen(|harness| harness.press_key(Key::Escape));
}

#[test]
fn a_touch_wakes_a_dimmed_screen() {
    input_wakes_a_dimmed_screen(Harness::tap_the_corner);
}

#[test]
fn the_first_input_on_a_dimmed_screen_wakes_it_and_acts_as_well() {
    let harness = Harness::new();
    harness.connect_with(dimming(100, 5, 20));
    harness.report(Some(PlaybackState::Paused));
    harness.advance(5 * MINUTE);

    harness.press_key("3");

    assert_eq!(harness.sent.take(), [InputAction::Next]);
}

#[test]
fn a_song_starting_wakes_a_dimmed_screen() {
    let harness = Harness::new();
    harness.connect_with(dimming(100, 5, 20));
    harness.report(None);
    harness.advance(5 * MINUTE);
    assert_eq!(harness.backlight(), on(20));

    harness.report(Some(PlaybackState::Playing));

    assert_eq!(harness.backlight(), on(100));
}

#[test]
fn new_settings_wake_a_dimmed_screen_so_a_change_can_be_seen() {
    let harness = Harness::new();
    harness.connect_with(dimming(100, 5, 20));
    harness.report(None);
    harness.advance(5 * MINUTE);
    assert_eq!(harness.backlight(), on(20));

    harness
        .screen
        .show(DaemonMessage::Settings(dimming(80, 5, 20)));

    assert_eq!(harness.backlight(), on(80));
}

#[test]
fn the_dim_brightness_is_never_above_the_normal_brightness() {
    let harness = Harness::new();
    harness.connect_with(dimming(30, 5, 60));
    harness.report(None);

    harness.advance(5 * MINUTE);

    assert_eq!(harness.backlight(), on(30));
}

#[test]
fn the_screen_goes_off_after_the_delay_not_connected() {
    let harness = Harness::new();
    harness.connect_with(going_off(30));

    harness.screen.show(DaemonMessage::Connected(false));
    harness.advance(30 * MINUTE - SECOND);
    assert_eq!(harness.backlight(), on(100));
    harness.advance(SECOND);

    assert_eq!(harness.backlight(), Backlight::Off);
    assert_eq!(harness.overlay(), "off");
}

#[test]
fn the_screen_stays_on_while_connected_however_idle() {
    let harness = Harness::new();
    harness.connect_with(going_off(5));
    harness.report(None);

    harness.advance(240 * MINUTE);

    assert_eq!(harness.backlight(), on(100));
}

#[test]
fn a_new_connected_brings_the_screen_back_on() {
    let harness = Harness::new();
    harness.connect_with(going_off(5));
    harness.screen.show(DaemonMessage::Connected(false));
    harness.advance(5 * MINUTE);
    assert_eq!(harness.backlight(), Backlight::Off);

    harness.screen.show(DaemonMessage::Connected(true));

    assert_eq!(harness.backlight(), on(100));
}

#[test]
fn the_delay_not_connected_starts_again_after_a_new_connected() {
    let harness = Harness::new();
    harness.connect_with(going_off(5));
    harness.screen.show(DaemonMessage::Connected(false));
    harness.advance(5 * MINUTE);
    harness.screen.show(DaemonMessage::Connected(true));
    harness.advance(10 * MINUTE);

    harness.screen.show(DaemonMessage::Connected(false));
    harness.advance(5 * MINUTE - SECOND);
    assert_eq!(harness.backlight(), on(100));
    harness.advance(SECOND);

    assert_eq!(harness.backlight(), Backlight::Off);
}

#[test]
fn input_brings_the_screen_back_while_not_connected_and_it_goes_off_again_later() {
    let harness = Harness::new();
    harness.connect_with(going_off(5));
    harness.screen.show(DaemonMessage::Connected(false));
    harness.advance(5 * MINUTE);
    assert_eq!(harness.backlight(), Backlight::Off);

    harness.press_key(Key::LeftArrow);
    assert_eq!(harness.backlight(), on(100));

    harness.advance(5 * MINUTE - SECOND);
    assert_eq!(harness.backlight(), on(100));
    harness.advance(SECOND);
    assert_eq!(harness.backlight(), Backlight::Off);
}

#[test]
fn the_first_input_on_a_screen_that_is_off_only_wakes_it() {
    let harness = Harness::new();
    harness.connect_with(going_off(5));
    harness.report(Some(PlaybackState::Playing));
    harness.screen.show(DaemonMessage::Connected(false));
    harness.advance(5 * MINUTE);
    assert_eq!(harness.backlight(), Backlight::Off);

    harness.press_key("3");

    assert_eq!(harness.sent.take(), []);
    assert_eq!(harness.backlight(), on(100));
    // The next one acts.
    harness.press_key("3");
    assert_eq!(harness.sent.take(), [InputAction::Next]);
}

#[test]
fn a_touch_on_a_screen_that_is_off_only_wakes_it() {
    let harness = Harness::new();
    harness.connect_with(going_off(5));
    harness.screen.show(DaemonMessage::Connected(false));
    harness.advance(5 * MINUTE);
    assert_eq!(harness.backlight(), Backlight::Off);

    harness.tap_the_corner();

    assert_eq!(harness.backlight(), on(100));
    assert_eq!(harness.sent.take(), []);
}

#[test]
fn the_screen_goes_off_dimmed_or_not_when_both_rules_are_on() {
    let harness = Harness::new();
    let mut settings = dimming(100, 5, 20);
    settings.screen_off = ScreenOff {
        enabled: true,
        after: ScreenOffDelay::new(30).unwrap(),
    };
    harness.connect_with(settings);
    harness.report(None);
    harness.screen.show(DaemonMessage::Connected(false));

    harness.advance(5 * MINUTE);
    assert_eq!(harness.backlight(), on(20));
    harness.advance(25 * MINUTE);

    assert_eq!(harness.backlight(), Backlight::Off);
}

impl Harness {
    /// A tap on the control labelled `label`.
    fn tap(&self, label: &str) {
        ElementHandle::find_by_accessible_label(&self.window, label)
            .next()
            .unwrap_or_else(|| panic!("no control labelled {label}"))
            .mock_single_click(PointerEventButton::Left);
    }

    /// A song on screen (so there are controls), and the screen off: the
    /// Device lost its Connected and the delay ran out.
    fn screen_off(&self) {
        self.connect_with(going_off(5));
        self.report(Some(PlaybackState::Paused));
        self.screen.show(DaemonMessage::Connected(false));
        self.advance(5 * MINUTE);
        assert_eq!(self.backlight(), Backlight::Off, "the screen is not off");
    }
}

#[test]
fn after_a_touch_wakes_the_screen_from_off_the_next_tap_on_a_control_acts() {
    let harness = Harness::new();
    harness.screen_off();

    // The touch that wakes the screen lands on a control and does not act.
    harness.tap("Next");
    assert_eq!(harness.sent.take(), []);
    assert_eq!(harness.backlight(), on(100));

    harness.tap("Next");
    assert_eq!(harness.sent.take(), [InputAction::Next]);
}

#[test]
fn lowering_the_normal_brightness_lowers_the_dim_level() {
    let harness = Harness::new();
    harness.connect_with(dimming(100, 5, 60));
    harness.report(None);
    harness.advance(5 * MINUTE);
    assert_eq!(harness.backlight(), on(60));

    // The new settings show at once, and the screen dims no further than
    // the normal brightness.
    harness
        .screen
        .show(DaemonMessage::Settings(dimming(40, 5, 60)));
    assert_eq!(harness.backlight(), on(40));
    harness.advance(5 * MINUTE);

    assert_eq!(harness.backlight(), on(40));
}

#[test]
fn raising_the_normal_brightness_above_the_dim_level_dims_to_the_dim_level_again() {
    let harness = Harness::new();
    harness.connect_with(dimming(40, 5, 60));
    harness.report(None);
    harness.advance(5 * MINUTE);
    assert_eq!(harness.backlight(), on(40));

    harness
        .screen
        .show(DaemonMessage::Settings(dimming(100, 5, 60)));
    assert_eq!(harness.backlight(), on(100));
    harness.advance(5 * MINUTE);

    assert_eq!(harness.backlight(), on(60));
}

#[test]
fn the_simulators_overlay_is_a_choice_and_without_it_the_backlight_still_decides() {
    let harness = Harness::new();
    harness.window.set_draws_overlay(false);
    harness.screen_off();

    assert!(
        ElementHandle::find_by_accessible_label(&harness.window, "Brightness")
            .next()
            .is_none(),
        "the overlay is drawn"
    );
    // The first touch on a screen that is off only wakes it, overlay or not.
    harness.tap("Next");
    assert_eq!(harness.sent.take(), []);
    assert_eq!(harness.backlight(), on(100));
}

// Button 4 turns the screen off by hand and on again. While it is off by hand,
// any input wakes it and only wakes it, and nothing else turns it on.

impl Harness {
    /// Connected with a song playing, so there are controls, and the screen
    /// turned off by button 4.
    fn screen_off_by_hand(&self) {
        self.connect_with(DeviceSettings::default());
        self.report(Some(PlaybackState::Playing));
        self.press_key("4");
        assert_eq!(
            self.backlight(),
            Backlight::Off,
            "button 4 did not turn it off"
        );
    }
}

#[test]
fn button_4_turns_the_screen_off_and_pressed_again_on_at_the_brightness() {
    let harness = Harness::new();
    harness.connect_with(DeviceSettings {
        brightness: brightness(70),
        ..DeviceSettings::default()
    });
    harness.report(Some(PlaybackState::Playing));

    harness.press_key("4");
    assert_eq!(harness.backlight(), Backlight::Off);
    assert_eq!(harness.overlay(), "off");

    harness.press_key("4");
    assert_eq!(harness.backlight(), on(70));
    assert_eq!(harness.overlay(), "70");
    // Button 4 sends nothing to the Tray app, either way.
    assert_eq!(harness.sent.take(), []);
}

#[test]
fn the_screen_stays_off_by_hand_across_a_song_change_and_a_new_connected() {
    let harness = Harness::new();
    harness.screen_off_by_hand();

    harness.report(Some(PlaybackState::Paused));
    harness.report(None);
    harness.screen.show(DaemonMessage::Connected(false));
    harness.screen.show(DaemonMessage::Connected(true));
    harness.report(Some(PlaybackState::Playing));
    harness.screen.show(DaemonMessage::Settings(going_off(5)));

    assert_eq!(harness.backlight(), Backlight::Off);
}

#[test]
fn the_screen_stays_off_by_hand_however_long_it_is_left() {
    let harness = Harness::new();
    harness.connect_with(dimming(100, 5, 20));
    harness.report(None);
    harness.press_key("4");

    // Dim when idle does not light it, and nothing else does with time.
    harness.advance(1000 * MINUTE);

    assert_eq!(harness.backlight(), Backlight::Off);
}

/// A screen turned off by hand that `input` wakes: it lights at the
/// brightness, `input` did nothing else, and the next input acts as usual.
fn input_only_wakes_a_screen_off_by_hand(input: impl Fn(&Harness)) {
    let harness = Harness::new();
    harness.screen_off_by_hand();

    input(&harness);

    assert_eq!(harness.backlight(), on(100));
    assert_eq!(harness.sent.take(), []);
    harness.press_key("3");
    assert_eq!(harness.sent.take(), [InputAction::Next]);
}

#[test]
fn a_button_only_wakes_a_screen_off_by_hand() {
    input_only_wakes_a_screen_off_by_hand(|harness| harness.press_key("1"));
}

#[test]
fn button_2_only_wakes_a_screen_off_by_hand() {
    input_only_wakes_a_screen_off_by_hand(|harness| harness.press_key("2"));
}

#[test]
fn the_dial_only_wakes_a_screen_off_by_hand() {
    input_only_wakes_a_screen_off_by_hand(|harness| harness.press_key(Key::RightArrow));
}

#[test]
fn the_dial_press_only_wakes_a_screen_off_by_hand() {
    input_only_wakes_a_screen_off_by_hand(|harness| harness.press_key(Key::Return));
}

#[test]
fn the_back_button_only_wakes_a_screen_off_by_hand() {
    input_only_wakes_a_screen_off_by_hand(|harness| harness.press_key(Key::Escape));
}

#[test]
fn a_touch_on_nothing_only_wakes_a_screen_off_by_hand() {
    input_only_wakes_a_screen_off_by_hand(Harness::tap_the_corner);
}

#[test]
fn a_touch_on_a_control_only_wakes_a_screen_off_by_hand() {
    input_only_wakes_a_screen_off_by_hand(|harness| harness.tap("Next"));
}

#[test]
fn button_4_on_a_screen_off_by_screen_off_wakes_it_and_does_nothing_else() {
    let harness = Harness::new();
    harness.screen_off();

    harness.press_key("4");

    assert_eq!(harness.backlight(), on(100));
    // It was lit by the wake, not turned off again by the press.
    harness.advance(SECOND);
    assert_eq!(harness.backlight(), on(100));
    assert_eq!(harness.sent.take(), []);
}

#[test]
fn button_4_on_a_dimmed_screen_lights_it_rather_than_turning_it_off() {
    let harness = Harness::new();
    harness.connect_with(dimming(80, 5, 20));
    harness.report(None);
    harness.advance(5 * MINUTE);
    assert_eq!(harness.backlight(), on(20));

    harness.press_key("4");

    assert_eq!(harness.backlight(), on(80));
    // Pressed again, on a lit screen, it turns it off.
    harness.press_key("4");
    assert_eq!(harness.backlight(), Backlight::Off);
}

#[test]
fn after_a_wake_from_off_by_hand_dim_when_idle_and_screen_off_work_as_before() {
    let harness = Harness::new();
    harness.connect_with(dimming(100, 5, 20));
    harness.report(None);
    harness.press_key("4");
    harness.press_key("1");
    assert_eq!(harness.backlight(), on(100));

    harness.advance(5 * MINUTE - SECOND);
    assert_eq!(harness.backlight(), on(100));
    harness.advance(SECOND);
    assert_eq!(harness.backlight(), on(20));
}

#[test]
fn without_button_4_screen_off_and_dim_when_idle_behave_as_before() {
    let harness = Harness::new();
    harness.screen_off();

    harness.press_key("1");
    assert_eq!(harness.backlight(), on(100));
    harness.advance(5 * MINUTE);
    assert_eq!(harness.backlight(), Backlight::Off);
}
