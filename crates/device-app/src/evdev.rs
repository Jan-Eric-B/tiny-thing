//! The Device's physical input, read straight from the kernel's evdev
//! devices: the buttons and the dial press (`gpio-keys-polled`), the dial
//! (`rotary`) and the touchscreen (`tlsc6x`). Decoding is pure, so it is
//! tested without a Device; only `spawn_readers` touches `/dev/input`.

use crate::DeviceInput;
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{LogicalPosition, LogicalSize};

/// The size of one `struct input_event` on the Device (aarch64): a 16-byte
/// timestamp, then type, code and value.
pub const EVENT_SIZE: usize = 24;

// Event types and codes from linux/input-event-codes.h.
pub const EV_SYN: u16 = 0x00;
pub const EV_KEY: u16 = 0x01;
pub const EV_REL: u16 = 0x02;
pub const EV_ABS: u16 = 0x03;
pub const SYN_REPORT: u16 = 0;
/// Events were lost because the reader fell behind.
pub const SYN_DROPPED: u16 = 3;
pub const KEY_ESC: u16 = 1;
pub const KEY_1: u16 = 2;
pub const KEY_2: u16 = 3;
pub const KEY_3: u16 = 4;
/// Button 4, which turns the screen off and on.
pub const KEY_4: u16 = 5;
pub const KEY_ENTER: u16 = 28;
/// The button on top beside the dial, unassigned.
pub const KEY_M: u16 = 50;
pub const BTN_TOUCH: u16 = 0x14a;
pub const REL_HWHEEL: u16 = 0x06;
pub const ABS_X: u16 = 0x00;
pub const ABS_Y: u16 = 0x01;
pub const ABS_MT_SLOT: u16 = 0x2f;
pub const ABS_MT_POSITION_X: u16 = 0x35;
pub const ABS_MT_POSITION_Y: u16 = 0x36;
pub const ABS_MT_TRACKING_ID: u16 = 0x39;
/// The last multitouch axis (`ABS_MT_TOOL_Y`).
const ABS_MT_LAST: u16 = 0x3d;

/// The environment variable that turns the picture on the display. Slint's
/// LinuxKMS backend reads it to rotate what it draws, and the touch decoder
/// reads the same one, so the picture and touch cannot disagree.
pub const ROTATION_VARIABLE: &str = "SLINT_KMS_ROTATION";

/// One evdev event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputEvent {
    pub kind: u16,
    pub code: u16,
    pub value: i32,
}

impl InputEvent {
    pub const fn new(kind: u16, code: u16, value: i32) -> Self {
        Self { kind, code, value }
    }

    /// Reads one event as the kernel writes it (little-endian aarch64).
    pub fn from_bytes(bytes: &[u8; EVENT_SIZE]) -> Self {
        Self {
            kind: u16::from_le_bytes([bytes[16], bytes[17]]),
            code: u16::from_le_bytes([bytes[18], bytes[19]]),
            value: i32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]),
        }
    }

    /// The end of a frame of events that belong together.
    pub const fn report() -> Self {
        Self::new(EV_SYN, SYN_REPORT, 0)
    }

    /// Events lost since the last frame.
    pub const fn dropped() -> Self {
        Self::new(EV_SYN, SYN_DROPPED, 0)
    }

    pub const fn key(code: u16, value: i32) -> Self {
        Self::new(EV_KEY, code, value)
    }

    pub const fn rel(code: u16, value: i32) -> Self {
        Self::new(EV_REL, code, value)
    }

    pub const fn abs(code: u16, value: i32) -> Self {
        Self::new(EV_ABS, code, value)
    }
}

/// The input a button event stands for: a press of the dial or of buttons
/// 1 to 4 or back. A release, a repeat and the top button stand for nothing.
pub fn button(event: InputEvent) -> Option<DeviceInput> {
    // 1 is a press; 0 a release and 2 a repeat (the Device sends none, but
    // a held key acts once either way).
    if event.kind != EV_KEY || event.value != 1 {
        return None;
    }
    match event.code {
        KEY_ENTER => Some(DeviceInput::DialPress),
        KEY_1 => Some(DeviceInput::Button1),
        KEY_2 => Some(DeviceInput::Button2),
        KEY_3 => Some(DeviceInput::Button3),
        KEY_4 => Some(DeviceInput::Button4),
        KEY_ESC => Some(DeviceInput::Back),
        _ => None,
    }
}

/// The dial clicks a dial event stands for, one input per click.
pub fn dial(event: InputEvent) -> impl Iterator<Item = DeviceInput> {
    let clicks = if event.kind == EV_REL && event.code == REL_HWHEEL {
        event.value.unsigned_abs()
    } else {
        0
    };
    // Which way `REL_HWHEEL` counts as positive; not yet checked by hand on
    // the Device. Swap the two to flip it.
    let input = if event.value > 0 {
        DeviceInput::DialClockwise
    } else {
        DeviceInput::DialCounterClockwise
    };
    (0..clicks).map(move |_| input)
}

/// How the picture is turned on the panel, in Slint's terms: the window is
/// drawn turned this far clockwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rotation {
    #[default]
    None,
    Clockwise90,
    Clockwise180,
    Clockwise270,
}

impl Rotation {
    /// Parses the degrees as Slint takes them: 0, 90, 180 or 270.
    pub fn from_degrees(degrees: &str) -> Result<Self, String> {
        match degrees.trim() {
            "0" => Ok(Self::None),
            "90" => Ok(Self::Clockwise90),
            "180" => Ok(Self::Clockwise180),
            "270" => Ok(Self::Clockwise270),
            other => Err(format!(
                "{ROTATION_VARIABLE} must be 0, 90, 180 or 270, not {other:?}"
            )),
        }
    }

    /// The rotation Slint draws with, from [`ROTATION_VARIABLE`]; none when it
    /// is not set.
    pub fn from_environment() -> Result<Self, String> {
        match std::env::var(ROTATION_VARIABLE) {
            Ok(degrees) => Self::from_degrees(&degrees),
            Err(_) => Ok(Self::None),
        }
    }

    pub fn degrees(self) -> u16 {
        match self {
            Self::None => 0,
            Self::Clockwise90 => 90,
            Self::Clockwise180 => 180,
            Self::Clockwise270 => 270,
        }
    }

    /// Where in the window a point of the panel is, both as fractions of the
    /// width and the height.
    pub fn panel_to_window(self, panel: Spot) -> Spot {
        let Spot { across, down } = panel;
        match self {
            Self::None => Spot { across, down },
            Self::Clockwise90 => Spot {
                across: down,
                down: 1.0 - across,
            },
            Self::Clockwise180 => Spot {
                across: 1.0 - across,
                down: 1.0 - down,
            },
            Self::Clockwise270 => Spot {
                across: 1.0 - down,
                down: across,
            },
        }
    }
}

/// A point as fractions of a width and a height, from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub across: f32,
    pub down: f32,
}

impl Spot {
    pub fn new(across: f32, down: f32) -> Self {
        Self { across, down }
    }

    /// The point in a window of this size.
    pub fn in_window(self, size: LogicalSize) -> LogicalPosition {
        LogicalPosition::new(self.across * size.width, self.down * size.height)
    }
}

/// The range one touchscreen axis reports, as the kernel's `input_absinfo`
/// gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Axis {
    pub minimum: i32,
    pub maximum: i32,
}

impl Axis {
    fn fraction(self, value: i32) -> f32 {
        let span = (self.maximum - self.minimum).max(1) as f32;
        ((value - self.minimum) as f32 / span).clamp(0.0, 1.0)
    }
}

/// The touchscreen's axes, in the panel's own portrait orientation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TouchAxes {
    pub x: Axis,
    pub y: Axis,
}

impl Default for TouchAxes {
    /// What the device tree gives the `tlsc6x` (`touchscreen-size-x`/`-y`),
    /// for when the kernel cannot be asked.
    fn default() -> Self {
        Self {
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
}

/// What a finger on the touchscreen does, in window fractions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pointer {
    Pressed(Spot),
    Moved(Spot),
    Released(Spot),
}

impl Pointer {
    /// The window events a mouse would send for the same, in a window of
    /// this logical size: a release also leaves the window, so nothing stays
    /// hovered after the finger lifts.
    pub fn window_events(self, size: LogicalSize) -> Vec<WindowEvent> {
        let button = PointerEventButton::Left;
        match self {
            Self::Pressed(spot) => {
                let position = spot.in_window(size);
                vec![
                    WindowEvent::PointerMoved { position },
                    WindowEvent::PointerPressed { position, button },
                ]
            }
            Self::Moved(spot) => vec![WindowEvent::PointerMoved {
                position: spot.in_window(size),
            }],
            Self::Released(spot) => vec![
                WindowEvent::PointerReleased {
                    position: spot.in_window(size),
                    button,
                },
                WindowEvent::PointerExited,
            ],
        }
    }
}

/// Turns the touchscreen's frames into one pointer: the finger in
/// multitouch slot 0 presses, moves and releases; further fingers are
/// ignored. A touchscreen without multitouch events is read from its
/// single-touch events instead; one with them never is, as the kernel points
/// those at whichever finger is oldest.
#[derive(Debug)]
pub struct Touch {
    rotation: Rotation,
    axes: TouchAxes,
    slot: i32,
    /// Whether any multitouch event has come.
    multitouch: bool,
    x: i32,
    y: i32,
    /// Whether the finger is down by the frame being read.
    down: bool,
    /// Whether it was down by the last complete frame.
    was_down: bool,
    moved: bool,
    /// Whether events were lost and the rest of the frame is discarded.
    dropping: bool,
}

impl Touch {
    /// `slot` is the multitouch slot the device reports for until it says
    /// otherwise (`ABS_MT_SLOT`'s value when it was opened).
    pub fn new(rotation: Rotation, axes: TouchAxes, slot: i32) -> Self {
        Self {
            rotation,
            axes,
            slot,
            multitouch: false,
            x: 0,
            y: 0,
            down: false,
            was_down: false,
            moved: false,
            dropping: false,
        }
    }

    /// Takes one event; at the end of a frame, returns what the finger did.
    pub fn feed(&mut self, event: InputEvent) -> Option<Pointer> {
        if (event.kind, event.code) == (EV_SYN, SYN_DROPPED) {
            self.dropping = true;
            return None;
        }
        if self.dropping {
            // What the finger did meanwhile is unknown: it counts as
            // lifted, and the next touch starts afresh.
            if (event.kind, event.code) == (EV_SYN, SYN_REPORT) {
                self.dropping = false;
                self.down = false;
                return self.end_frame();
            }
            return None;
        }
        if event.kind == EV_ABS && (ABS_MT_SLOT..=ABS_MT_LAST).contains(&event.code) {
            self.multitouch = true;
        }
        let slot_0 = self.slot == 0;
        let single = !self.multitouch;
        match (event.kind, event.code) {
            (EV_KEY, BTN_TOUCH) if single => self.down = event.value != 0,
            (EV_ABS, ABS_X) if single => self.set_x(event.value),
            (EV_ABS, ABS_Y) if single => self.set_y(event.value),
            (EV_ABS, ABS_MT_SLOT) => self.slot = event.value,
            (EV_ABS, ABS_MT_TRACKING_ID) if slot_0 => self.down = event.value >= 0,
            (EV_ABS, ABS_MT_POSITION_X) if slot_0 => self.set_x(event.value),
            (EV_ABS, ABS_MT_POSITION_Y) if slot_0 => self.set_y(event.value),
            (EV_SYN, SYN_REPORT) => return self.end_frame(),
            _ => {}
        }
        None
    }

    fn set_x(&mut self, x: i32) {
        self.moved |= x != self.x;
        self.x = x;
    }

    fn set_y(&mut self, y: i32) {
        self.moved |= y != self.y;
        self.y = y;
    }

    fn end_frame(&mut self) -> Option<Pointer> {
        let panel = Spot::new(self.axes.x.fraction(self.x), self.axes.y.fraction(self.y));
        let spot = self.rotation.panel_to_window(panel);
        let pointer = match (self.was_down, self.down) {
            (false, true) => Some(Pointer::Pressed(spot)),
            (true, true) if self.moved => Some(Pointer::Moved(spot)),
            (true, false) => Some(Pointer::Released(spot)),
            _ => None,
        };
        self.was_down = self.down;
        self.moved = false;
        pointer
    }
}

#[cfg(all(feature = "device", target_os = "linux"))]
pub use reader::spawn_readers;

/// Reading the devices, on the Device only.
#[cfg(all(feature = "device", target_os = "linux"))]
mod reader {
    use super::{
        ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_SLOT, Axis, EVENT_SIZE, InputEvent, Rotation,
        Touch, TouchAxes, button, dial,
    };
    use slint::ComponentHandle;
    use std::fs::File;
    use std::io::Read;
    use std::path::{Path, PathBuf};

    /// Reads the Device's input devices on threads of their own and hands
    /// each decoded input to the UI thread. Devices are found by name under
    /// `/sys/class/input`; a missing one is logged and left out. Each is
    /// grabbed, so that its keys do not also reach the kernel's console
    /// (where a login prompt would collect them).
    ///
    /// Touch is placed in the window's logical size, which is its size in
    /// pixels as long as `SLINT_SCALE_FACTOR` is unset (1).
    pub fn spawn_readers(window: slint::Weak<crate::AppWindow>, rotation: Rotation) {
        let buttons = window.clone();
        if let Some((_, file)) = open("gpio-keys-polled", "buttons") {
            spawn("buttons", file, move |event| {
                if let Some(input) = button(event) {
                    send_input(&buttons, input);
                }
            });
        }
        let turns = window.clone();
        if let Some((_, file)) = open("rotary", "dial") {
            spawn("dial", file, move |event| {
                for input in dial(event) {
                    send_input(&turns, input);
                }
            });
        }
        if let Some((path, file)) = open("tlsc6x", "touchscreen") {
            let axes = touch_axes(&file, &path);
            let slot = match absolute_info(&file, ABS_MT_SLOT) {
                Ok(info) => info.value,
                Err(error) => {
                    tracing::warn!(%error, "cannot read the touchscreen's slot; taking 0");
                    0
                }
            };
            tracing::info!(?axes, slot, "touchscreen axes");
            let mut touch = Touch::new(rotation, axes, slot);
            spawn("touchscreen", file, move |event| {
                if let Some(pointer) = touch.feed(event) {
                    let window = window.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(window) = window.upgrade() {
                            let window = window.window();
                            let size = window.size().to_logical(window.scale_factor());
                            for event in pointer.window_events(size) {
                                window.dispatch_event(event);
                            }
                        }
                    });
                }
            });
        }
    }

    fn send_input(window: &slint::Weak<crate::AppWindow>, input: crate::DeviceInput) {
        let window = window.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(window) = window.upgrade() {
                window.invoke_device_input(input);
            }
        });
    }

    /// Finds the device by name, opens and grabs it.
    fn open(device_name: &'static str, role: &'static str) -> Option<(PathBuf, File)> {
        let Some(path) = find_device(device_name) else {
            tracing::warn!(device_name, role, "input device not found");
            return None;
        };
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), role, "cannot open input device");
                return None;
            }
        };
        match ioctl::grab(&file) {
            Ok(()) => {
                tracing::info!(path = %path.display(), device_name, role, "input device grabbed")
            }
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), role, "cannot grab input device; reading it anyway");
            }
        }
        Some((path, file))
    }

    fn touch_axes(file: &File, path: &Path) -> TouchAxes {
        let axis = |code| {
            absolute_info(file, code).map(|info| Axis {
                minimum: info.minimum,
                maximum: info.maximum,
            })
        };
        match (axis(ABS_MT_POSITION_X), axis(ABS_MT_POSITION_Y)) {
            (Ok(x), Ok(y)) => TouchAxes { x, y },
            (Err(error), _) | (_, Err(error)) => {
                let axes = TouchAxes::default();
                tracing::warn!(%error, path = %path.display(), ?axes, "cannot read the touchscreen's axes; taking the device tree's");
                axes
            }
        }
    }

    fn absolute_info(file: &File, code: u16) -> std::io::Result<ioctl::AbsoluteInfo> {
        ioctl::absolute_info(file, code)
    }

    fn spawn(
        role: &'static str,
        mut file: File,
        mut handle: impl FnMut(InputEvent) + Send + 'static,
    ) {
        let spawned = std::thread::Builder::new()
            .name(format!("input-{role}"))
            .spawn(move || {
                let mut bytes = [0u8; EVENT_SIZE];
                loop {
                    if let Err(error) = file.read_exact(&mut bytes) {
                        tracing::error!(%error, role, "input device stopped");
                        return;
                    }
                    handle(InputEvent::from_bytes(&bytes));
                }
            });
        if let Err(error) = spawned {
            tracing::error!(%error, role, "cannot start the input thread");
        }
    }

    /// The `/dev/input/event*` whose device has this name.
    fn find_device(name: &str) -> Option<PathBuf> {
        let entries = std::fs::read_dir("/sys/class/input").ok()?;
        entries.flatten().find_map(|entry| {
            let file_name = entry.file_name();
            let event = file_name.to_str()?;
            if !event.starts_with("event") {
                return None;
            }
            let found = std::fs::read_to_string(entry.path().join("device/name")).ok()?;
            (found.trim() == name).then(|| Path::new("/dev/input").join(event))
        })
    }

    /// The two evdev ioctls the Device app needs, the only `unsafe` code in
    /// it: std has no ioctl, and these two do not justify another crate.
    #[allow(unsafe_code)]
    mod ioctl {
        use std::fs::File;
        use std::os::fd::AsRawFd;

        /// `EVIOCGRAB`: `_IOW('E', 0x90, int)`.
        const EVIOCGRAB: u32 = 0x4004_4590;
        /// `EVIOCGABS(axis)`: `_IOR('E', 0x40 + axis, struct input_absinfo)`.
        const EVIOCGABS_BASE: u32 = 0x8018_4540;

        /// The kernel's `struct input_absinfo`.
        #[derive(Debug, Default, Clone, Copy)]
        #[repr(C)]
        pub struct AbsoluteInfo {
            pub value: i32,
            pub minimum: i32,
            pub maximum: i32,
            pub fuzz: i32,
            pub flat: i32,
            pub resolution: i32,
        }

        /// Makes this open file the device's only reader, until it is closed.
        pub fn grab(file: &File) -> std::io::Result<()> {
            // SAFETY: EVIOCGRAB takes its argument by value (1 = grab), not
            // through a pointer, and `file` is an open descriptor for the
            // whole call.
            let result = unsafe { libc::ioctl(file.as_raw_fd(), EVIOCGRAB as libc::Ioctl, 1) };
            check(result)
        }

        /// The current value and range of an absolute axis.
        pub fn absolute_info(file: &File, axis: u16) -> std::io::Result<AbsoluteInfo> {
            let mut info = AbsoluteInfo::default();
            let request = EVIOCGABS_BASE + u32::from(axis);
            // SAFETY: EVIOCGABS writes one `struct input_absinfo` (24 bytes,
            // six ints, which `AbsoluteInfo` mirrors with `repr(C)`) through
            // the pointer, which points at `info` for the whole call.
            let result = unsafe {
                libc::ioctl(
                    file.as_raw_fd(),
                    request as libc::Ioctl,
                    &mut info as *mut AbsoluteInfo,
                )
            };
            check(result).map(|()| info)
        }

        fn check(result: libc::c_int) -> std::io::Result<()> {
            if result < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        }
    }
}
