//! The Device's evdev input decoded into the Device app's inputs: buttons,
//! dial and touch, the touch turned the same way as the picture.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_app::DeviceInput;
use device_app::evdev::{
    ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_SLOT, ABS_MT_TRACKING_ID, ABS_X, ABS_Y, Axis,
    BTN_TOUCH, EVENT_SIZE, InputEvent, KEY_1, KEY_2, KEY_3, KEY_4, KEY_ENTER, KEY_ESC, KEY_M,
    Pointer, REL_HWHEEL, Rotation, Spot, Touch, TouchAxes, button, dial,
};

fn press(code: u16) -> InputEvent {
    InputEvent::key(code, 1)
}

#[test]
fn a_button_press_is_its_input() {
    assert_eq!(button(press(KEY_ENTER)), Some(DeviceInput::DialPress));
    assert_eq!(button(press(KEY_1)), Some(DeviceInput::Button1));
    assert_eq!(button(press(KEY_2)), Some(DeviceInput::Button2));
    assert_eq!(button(press(KEY_3)), Some(DeviceInput::Button3));
    assert_eq!(button(press(KEY_4)), Some(DeviceInput::Button4));
    assert_eq!(button(press(KEY_ESC)), Some(DeviceInput::Back));
}

#[test]
fn releases_and_repeats_are_nothing() {
    assert_eq!(button(InputEvent::key(KEY_ENTER, 0)), None);
    assert_eq!(button(InputEvent::key(KEY_ENTER, 2)), None);
    assert_eq!(button(InputEvent::key(KEY_1, 2)), None);
}

#[test]
fn the_top_button_is_nothing() {
    assert_eq!(button(press(KEY_M)), None);
}

#[test]
fn events_of_another_kind_are_no_button() {
    assert_eq!(button(InputEvent::report()), None);
    assert_eq!(button(InputEvent::rel(REL_HWHEEL, 1)), None);
}

#[test]
fn one_dial_click_each_way_is_one_volume_step() {
    let positive: Vec<_> = dial(InputEvent::rel(REL_HWHEEL, 1)).collect();
    let negative: Vec<_> = dial(InputEvent::rel(REL_HWHEEL, -1)).collect();
    assert_eq!(positive.len(), 1);
    assert_eq!(negative.len(), 1);
    assert_ne!(positive, negative);
    for input in positive.iter().chain(&negative) {
        assert!(matches!(
            input,
            DeviceInput::DialClockwise | DeviceInput::DialCounterClockwise
        ));
    }
}

#[test]
fn a_fast_turn_reported_at_once_steps_once_per_click() {
    let one = dial(InputEvent::rel(REL_HWHEEL, -1)).next();
    let steps: Vec<_> = dial(InputEvent::rel(REL_HWHEEL, -3)).collect();
    assert_eq!(steps, vec![one.unwrap(); 3]);
}

#[test]
fn other_events_are_no_dial_turn() {
    assert_eq!(dial(InputEvent::rel(0x08, 1)).count(), 0);
    assert_eq!(dial(InputEvent::report()).count(), 0);
    assert_eq!(dial(press(KEY_1)).count(), 0);
}

#[test]
fn an_event_is_read_as_the_kernel_writes_it() {
    // A 16-byte timestamp, then EV_REL, REL_HWHEEL, -1.
    let mut bytes = [0u8; EVENT_SIZE];
    bytes[..16].fill(0xab);
    bytes[16..18].copy_from_slice(&2u16.to_le_bytes());
    bytes[18..20].copy_from_slice(&REL_HWHEEL.to_le_bytes());
    bytes[20..].copy_from_slice(&(-1i32).to_le_bytes());
    assert_eq!(
        InputEvent::from_bytes(&bytes),
        InputEvent::rel(REL_HWHEEL, -1)
    );
}

/// The `tlsc6x`'s axes: 0 to 480 across the portrait panel, 0 to 800 down.
fn axes() -> TouchAxes {
    TouchAxes {
        x: Axis {
            minimum: 0,
            maximum: 480,
        },
        y: Axis {
            minimum: 0,
            maximum: 800,
        },
    }
}

fn touch(rotation: Rotation) -> Touch {
    Touch::new(rotation, axes(), 0)
}

/// A finger touching down in slot 0 at this panel point: multitouch protocol
/// B with the single-touch emulation, as `tlsc6x` sends it.
fn finger_down(x: i32, y: i32) -> Vec<InputEvent> {
    vec![
        InputEvent::abs(ABS_MT_SLOT, 0),
        InputEvent::abs(ABS_MT_TRACKING_ID, 7),
        InputEvent::abs(ABS_MT_POSITION_X, x),
        InputEvent::abs(ABS_MT_POSITION_Y, y),
        InputEvent::key(BTN_TOUCH, 1),
        InputEvent::abs(ABS_X, x),
        InputEvent::abs(ABS_Y, y),
        InputEvent::report(),
    ]
}

fn finger_moved(x: i32, y: i32) -> Vec<InputEvent> {
    vec![
        InputEvent::abs(ABS_MT_POSITION_X, x),
        InputEvent::abs(ABS_MT_POSITION_Y, y),
        InputEvent::abs(ABS_X, x),
        InputEvent::abs(ABS_Y, y),
        InputEvent::report(),
    ]
}

fn finger_up() -> Vec<InputEvent> {
    vec![
        InputEvent::abs(ABS_MT_TRACKING_ID, -1),
        InputEvent::key(BTN_TOUCH, 0),
        InputEvent::report(),
    ]
}

fn feed(touch: &mut Touch, events: Vec<InputEvent>) -> Vec<Pointer> {
    events
        .into_iter()
        .filter_map(|event| touch.feed(event))
        .collect()
}

fn at(across: f32, down: f32) -> Spot {
    Spot::new(across, down)
}

#[test]
fn a_touch_presses_moves_and_releases_at_rotated_coordinates() {
    // Turned 90 degrees clockwise, the window's top left corner is at the
    // panel's top right; the window's x runs down the panel.
    let mut touch = touch(Rotation::Clockwise90);
    assert_eq!(
        feed(&mut touch, finger_down(360, 600)),
        vec![Pointer::Pressed(at(0.75, 0.25))]
    );
    assert_eq!(
        feed(&mut touch, finger_moved(120, 200)),
        vec![Pointer::Moved(at(0.25, 0.75))]
    );
    assert_eq!(
        feed(&mut touch, finger_up()),
        vec![Pointer::Released(at(0.25, 0.75))]
    );
}

#[test]
fn each_rotation_puts_the_window_where_slint_draws_it() {
    let pressed_at = |rotation| feed(&mut touch(rotation), finger_down(360, 600));
    assert_eq!(
        pressed_at(Rotation::None),
        vec![Pointer::Pressed(at(0.75, 0.75))]
    );
    assert_eq!(
        pressed_at(Rotation::Clockwise90),
        vec![Pointer::Pressed(at(0.75, 0.25))]
    );
    assert_eq!(
        pressed_at(Rotation::Clockwise180),
        vec![Pointer::Pressed(at(0.25, 0.25))]
    );
    assert_eq!(
        pressed_at(Rotation::Clockwise270),
        vec![Pointer::Pressed(at(0.25, 0.75))]
    );
}

#[test]
fn the_axes_the_kernel_reports_scale_the_touch() {
    let doubled = TouchAxes {
        x: Axis {
            minimum: 0,
            maximum: 960,
        },
        y: Axis {
            minimum: 100,
            maximum: 1700,
        },
    };
    let mut touch = Touch::new(Rotation::None, doubled, 0);
    assert_eq!(
        feed(&mut touch, finger_down(720, 1300)),
        vec![Pointer::Pressed(at(0.75, 0.75))]
    );
}

#[test]
fn a_frame_without_change_is_nothing() {
    let mut touch = touch(Rotation::Clockwise90);
    feed(&mut touch, finger_down(100, 100));
    assert_eq!(feed(&mut touch, finger_moved(100, 100)), vec![]);
    assert_eq!(feed(&mut touch, vec![InputEvent::report()]), vec![]);
}

#[test]
fn a_second_finger_is_ignored() {
    let mut touch = touch(Rotation::None);
    feed(&mut touch, finger_down(120, 200));
    let second_finger = vec![
        InputEvent::abs(ABS_MT_SLOT, 1),
        InputEvent::abs(ABS_MT_TRACKING_ID, 8),
        InputEvent::abs(ABS_MT_POSITION_X, 360),
        InputEvent::abs(ABS_MT_POSITION_Y, 600),
        InputEvent::report(),
    ];
    assert_eq!(feed(&mut touch, second_finger), vec![]);
    let second_lifts = vec![
        InputEvent::abs(ABS_MT_TRACKING_ID, -1),
        InputEvent::report(),
    ];
    assert_eq!(feed(&mut touch, second_lifts), vec![]);
    let first_lifts = vec![
        InputEvent::abs(ABS_MT_SLOT, 0),
        InputEvent::abs(ABS_MT_TRACKING_ID, -1),
        InputEvent::key(BTN_TOUCH, 0),
        InputEvent::report(),
    ];
    assert_eq!(
        feed(&mut touch, first_lifts),
        vec![Pointer::Released(at(0.25, 0.25))]
    );
}

#[test]
fn the_single_touch_emulation_does_not_move_the_first_finger() {
    let mut touch = touch(Rotation::None);
    // Finger A in slot 0, then finger B in slot 1.
    feed(&mut touch, finger_down(120, 200));
    let b_down = vec![
        InputEvent::abs(ABS_MT_SLOT, 1),
        InputEvent::abs(ABS_MT_TRACKING_ID, 8),
        InputEvent::abs(ABS_MT_POSITION_X, 360),
        InputEvent::abs(ABS_MT_POSITION_Y, 600),
        InputEvent::report(),
    ];
    assert_eq!(feed(&mut touch, b_down), vec![]);
    // A lifts; the emulation now follows B.
    let a_lifts = vec![
        InputEvent::abs(ABS_MT_SLOT, 0),
        InputEvent::abs(ABS_MT_TRACKING_ID, -1),
        InputEvent::abs(ABS_X, 360),
        InputEvent::abs(ABS_Y, 600),
        InputEvent::report(),
    ];
    assert_eq!(
        feed(&mut touch, a_lifts),
        vec![Pointer::Released(at(0.25, 0.25))]
    );
    // A taps again elsewhere while B stays; the emulation still says B.
    let a_again = vec![
        InputEvent::abs(ABS_MT_TRACKING_ID, 9),
        InputEvent::abs(ABS_MT_POSITION_X, 240),
        InputEvent::abs(ABS_MT_POSITION_Y, 400),
        InputEvent::abs(ABS_X, 360),
        InputEvent::abs(ABS_Y, 600),
        InputEvent::report(),
    ];
    assert_eq!(
        feed(&mut touch, a_again),
        vec![Pointer::Pressed(at(0.5, 0.5))]
    );
}

#[test]
fn a_touchscreen_without_multitouch_is_read_from_its_single_touch_events() {
    let mut touch = touch(Rotation::None);
    let down = vec![
        InputEvent::key(BTN_TOUCH, 1),
        InputEvent::abs(ABS_X, 360),
        InputEvent::abs(ABS_Y, 600),
        InputEvent::report(),
    ];
    assert_eq!(
        feed(&mut touch, down),
        vec![Pointer::Pressed(at(0.75, 0.75))]
    );
    let up = vec![InputEvent::key(BTN_TOUCH, 0), InputEvent::report()];
    assert_eq!(
        feed(&mut touch, up),
        vec![Pointer::Released(at(0.75, 0.75))]
    );
}

#[test]
fn the_slot_the_device_was_on_when_opened_counts() {
    // Opened while the touchscreen was on slot 1: its positions are not
    // the first finger's until it switches to slot 0.
    let mut touch = Touch::new(Rotation::None, axes(), 1);
    let slot_1 = vec![
        InputEvent::abs(ABS_MT_TRACKING_ID, 3),
        InputEvent::abs(ABS_MT_POSITION_X, 360),
        InputEvent::report(),
    ];
    assert_eq!(feed(&mut touch, slot_1), vec![]);
}

#[test]
fn lost_events_lift_the_finger() {
    let mut touch = touch(Rotation::None);
    feed(&mut touch, finger_down(120, 200));
    let lost = vec![
        InputEvent::dropped(),
        InputEvent::abs(ABS_MT_POSITION_X, 360),
        InputEvent::abs(ABS_MT_POSITION_Y, 600),
    ];
    assert_eq!(feed(&mut touch, lost), vec![]);
    // Released where it was last known; what came after the loss is
    // discarded up to the end of that frame.
    assert_eq!(
        feed(&mut touch, vec![InputEvent::report()]),
        vec![Pointer::Released(at(0.25, 0.25))]
    );
    // A new touch afterwards works as before.
    assert_eq!(
        feed(&mut touch, finger_down(360, 600)),
        vec![Pointer::Pressed(at(0.75, 0.75))]
    );
}

#[test]
fn lost_events_without_a_finger_down_are_nothing() {
    let mut touch = touch(Rotation::None);
    let lost = vec![
        InputEvent::dropped(),
        InputEvent::abs(ABS_MT_TRACKING_ID, 4),
        InputEvent::report(),
    ];
    assert_eq!(feed(&mut touch, lost), vec![]);
}

#[test]
fn the_rotation_is_read_as_slint_reads_it() {
    assert_eq!(Rotation::from_degrees("0"), Ok(Rotation::None));
    assert_eq!(Rotation::from_degrees("90"), Ok(Rotation::Clockwise90));
    assert_eq!(Rotation::from_degrees("180"), Ok(Rotation::Clockwise180));
    assert_eq!(Rotation::from_degrees("270"), Ok(Rotation::Clockwise270));
    assert!(Rotation::from_degrees("45").is_err());
    assert!(Rotation::from_degrees("left").is_err());
}
