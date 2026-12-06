//! Seam 3 (Slint testing backend): a finger on the Device's touchscreen,
//! decoded from its evdev frames in the panel's own portrait coordinates and
//! turned like the picture, hits the control drawn under it.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_app::AppWindow;
use device_app::evdev::{
    ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_SLOT, ABS_MT_TRACKING_ID, ABS_X, ABS_Y, BTN_TOUCH,
    InputEvent, Rotation, Touch, TouchAxes,
};
use device_app::screen::Screen;
use i_slint_backend_testing::ElementHandle;
use protocol::local::DaemonMessage;
use protocol::{InputAction, NowPlaying, PlaybackRate, PlaybackState, Progress};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

struct Harness {
    window: AppWindow,
    screen: Screen,
    sent: Rc<RefCell<Vec<InputAction>>>,
}

impl Harness {
    fn new() -> Self {
        device_app::fonts::install_repo_fonts().unwrap();
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let sent = Rc::new(RefCell::new(Vec::new()));
        let recorder = Rc::clone(&sent);
        let screen = Screen::new(&window, move |action| recorder.borrow_mut().push(action));
        window.show().unwrap();
        Self {
            window,
            screen,
            sent,
        }
    }

    /// Plays a 100-second song that can seek, 10 seconds in.
    fn play(&self) {
        self.screen.show(DaemonMessage::NowPlaying(Some(NowPlaying {
            title: "Teardrop".to_owned(),
            artist: "Massive Attack".to_owned(),
            playback: PlaybackState::Playing,
            artwork: None,
            progress: Progress::new(
                Duration::from_secs(10),
                Duration::from_secs(100),
                PlaybackRate::NORMAL,
                true,
            )
            .ok(),
        })));
    }

    /// Where in the window this fraction across and down the element is.
    fn point_in(&self, label: &str, across: f32, down: f32) -> (f32, f32) {
        let element = ElementHandle::find_by_accessible_label(&self.window, label)
            .next()
            .unwrap_or_else(|| panic!("nothing labelled {label:?}"));
        let (position, size) = (element.absolute_position(), element.size());
        (
            position.x + size.width * across,
            position.y + size.height * down,
        )
    }

    /// A finger taps the touchscreen at this panel point.
    fn tap_panel(&self, rotation: Rotation, x: f32, y: f32) {
        let mut touch = Touch::new(rotation, TouchAxes::default(), 0);
        let (x, y) = (x.round() as i32, y.round() as i32);
        let frames = [
            InputEvent::abs(ABS_MT_SLOT, 0),
            InputEvent::abs(ABS_MT_TRACKING_ID, 1),
            InputEvent::abs(ABS_MT_POSITION_X, x),
            InputEvent::abs(ABS_MT_POSITION_Y, y),
            InputEvent::key(BTN_TOUCH, 1),
            InputEvent::abs(ABS_X, x),
            InputEvent::abs(ABS_Y, y),
            InputEvent::report(),
            InputEvent::abs(ABS_MT_TRACKING_ID, -1),
            InputEvent::key(BTN_TOUCH, 0),
            InputEvent::report(),
        ];
        for pointer in frames.into_iter().filter_map(|event| touch.feed(event)) {
            let window = self.window.window();
            let size = window.size().to_logical(window.scale_factor());
            for event in pointer.window_events(size) {
                window.dispatch_event(event);
            }
        }
    }

    fn sent(&self) -> Vec<InputAction> {
        self.sent.take()
    }
}

/// The touchscreen point under a window point, with the picture turned 90
/// degrees clockwise: the window's left edge runs down the panel's right
/// edge. The 800x480 window fills the 480x800 panel, whose touchscreen
/// counts one unit per pixel.
fn panel_point_turned_90((x, y): (f32, f32)) -> (f32, f32) {
    (480.0 - y, x)
}

#[test]
fn a_tap_on_the_turned_panel_hits_the_control_drawn_there() {
    let harness = Harness::new();
    harness.play();

    let (x, y) = panel_point_turned_90(harness.point_in("Next", 0.5, 0.5));
    harness.tap_panel(Rotation::Clockwise90, x, y);
    assert_eq!(harness.sent(), [InputAction::Next]);

    let (x, y) = panel_point_turned_90(harness.point_in("Previous", 0.5, 0.5));
    harness.tap_panel(Rotation::Clockwise90, x, y);
    assert_eq!(harness.sent(), [InputAction::Previous]);
}

#[test]
fn a_tap_on_the_turned_panel_seeks_where_the_bar_is_drawn() {
    let harness = Harness::new();
    harness.play();

    let (x, y) = panel_point_turned_90(harness.point_in("Progress", 0.75, 0.5));
    harness.tap_panel(Rotation::Clockwise90, x, y);

    let sent = harness.sent();
    let [InputAction::Seek(position)] = sent[..] else {
        panic!("expected one seek, got {sent:?}");
    };
    // Three quarters of 100 seconds, give or take the rounding to whole
    // touchscreen units.
    assert!(
        position.abs_diff(Duration::from_secs(75)) < Duration::from_secs(1),
        "seeked to {position:?}"
    );
}
