//! What each input on the Device does.

use crate::{DeviceInput, TouchControl};
use protocol::InputAction;

/// What a physical input does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceAction {
    /// Goes to the Tray app.
    Input(InputAction),
    /// Switches between the Now Playing and the Clock screen, on the Device
    /// only.
    Back,
}

/// The action a physical input stands for: the dial press and button 2 play
/// or pause, buttons 1 and 3 go to the previous and the next song, turning
/// the dial steps the Volume up (clockwise) or down, and the back button
/// switches screens.
pub fn device_input_action(input: DeviceInput) -> DeviceAction {
    let action = match input {
        DeviceInput::DialPress | DeviceInput::Button2 => InputAction::PlayPause,
        DeviceInput::Button1 => InputAction::Previous,
        DeviceInput::Button3 => InputAction::Next,
        DeviceInput::DialClockwise => InputAction::VolumeUp,
        DeviceInput::DialCounterClockwise => InputAction::VolumeDown,
        DeviceInput::Back => return DeviceAction::Back,
    };
    DeviceAction::Input(action)
}

/// The action an on-screen control stands for.
pub fn touch_control_action(control: TouchControl) -> InputAction {
    match control {
        TouchControl::Previous => InputAction::Previous,
        TouchControl::PlayPause => InputAction::PlayPause,
        TouchControl::Next => InputAction::Next,
    }
}
