use crate::Percent;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::Duration;

/// A whole number from `MIN` to `MAX` in steps of `STEP` from `MIN`. Nothing
/// else can be made, also not from the wire: a message with another value
/// fails to read.
///
/// The settings that come in steps ([`Brightness`], [`DimDelay`],
/// [`ScreenOffDelay`]) are built on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct Stepped<const MIN: u16, const MAX: u16, const STEP: u16>(u16);

/// A value that is no [`Stepped`] of its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub struct SteppedError {
    pub value: u16,
    pub min: u16,
    pub max: u16,
    pub step: u16,
}

impl fmt::Display for SteppedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} is not from {} to {}", self.value, self.min, self.max)?;
        if self.step > 1 {
            write!(f, " in steps of {}", self.step)?;
        }
        Ok(())
    }
}

impl<const MIN: u16, const MAX: u16, const STEP: u16> Stepped<MIN, MAX, STEP> {
    /// `value`, which must be one of the steps from `MIN` to `MAX`.
    pub const fn new(value: u16) -> Result<Self, SteppedError> {
        const { assert!(STEP > 0 && MIN <= MAX, "an empty or zero-step range") };
        if value >= MIN && value <= MAX && (value - MIN).is_multiple_of(STEP) {
            Ok(Self(value))
        } else {
            Err(SteppedError {
                value,
                min: MIN,
                max: MAX,
                step: STEP,
            })
        }
    }

    /// The value.
    pub const fn get(self) -> u16 {
        self.0
    }
}

impl<const MIN: u16, const MAX: u16, const STEP: u16> TryFrom<u16> for Stepped<MIN, MAX, STEP> {
    type Error = SteppedError;

    fn try_from(value: u16) -> Result<Self, SteppedError> {
        Self::new(value)
    }
}

impl<const MIN: u16, const MAX: u16, const STEP: u16> From<Stepped<MIN, MAX, STEP>> for u16 {
    fn from(stepped: Stepped<MIN, MAX, STEP>) -> Self {
        stepped.0
    }
}

/// A whole number of minutes from `MIN` to `MAX`.
pub type Minutes<const MIN: u16, const MAX: u16> = Stepped<MIN, MAX, 1>;

/// A number of minutes outside the range a [`Minutes`] holds.
pub type MinutesError = SteppedError;

impl<const MIN: u16, const MAX: u16> Minutes<MIN, MAX> {
    /// The number of minutes.
    pub const fn minutes(self) -> u16 {
        self.get()
    }

    /// The same time as a duration.
    pub const fn duration(self) -> Duration {
        Duration::from_secs(self.get() as u64 * 60)
    }
}

/// How long nothing has to happen before the screen dims: 1 to 60 minutes.
pub type DimDelay = Minutes<1, 60>;

/// How long the Device has to be not Connected before the screen goes off:
/// 5 to 240 minutes.
pub type ScreenOffDelay = Minutes<5, 240>;

const BRIGHTNESS_MIN: u8 = 10;
const BRIGHTNESS_MAX: u8 = 100;
const BRIGHTNESS_STEP: u8 = 5;

/// The values a [`Brightness`] can have.
type BrightnessSteps =
    Stepped<{ BRIGHTNESS_MIN as u16 }, { BRIGHTNESS_MAX as u16 }, { BRIGHTNESS_STEP as u16 }>;

/// How bright the Device's screen is: 10 to 100 percent in steps of 5. Nothing
/// else can be made, also not from the wire: a message with another value
/// fails to read. In particular it is never 0 %, which is [`Backlight::Off`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct Brightness(Percent);

/// A value that is no [`Brightness`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "{} % is not a brightness: {} to {} % in steps of {}",
    .0.value, .0.min, .0.max, .0.step
)]
pub struct BrightnessError(pub SteppedError);

impl Brightness {
    /// 10 %: dark enough to sleep next to, still readable.
    pub const MIN: Self = Self(Percent(BRIGHTNESS_MIN));
    /// 100 %.
    pub const MAX: Self = Self(Percent(BRIGHTNESS_MAX));
    /// The distance between two brightnesses, in percent.
    pub const STEP: u8 = BRIGHTNESS_STEP;

    /// `percent`, which must be one of the steps from [`MIN`](Self::MIN) to
    /// [`MAX`](Self::MAX).
    pub const fn new(percent: u8) -> Result<Self, BrightnessError> {
        match BrightnessSteps::new(percent as u16) {
            Ok(_) => Ok(Self(Percent(percent))),
            Err(error) => Err(BrightnessError(error)),
        }
    }

    /// The brightness in percent.
    pub const fn get(self) -> u8 {
        self.0.get()
    }

    /// The brightness as a [`Percent`].
    pub const fn percent(self) -> Percent {
        self.0
    }
}

impl TryFrom<u8> for Brightness {
    type Error = BrightnessError;

    fn try_from(percent: u8) -> Result<Self, BrightnessError> {
        Self::new(percent)
    }
}

impl From<Brightness> for u8 {
    fn from(brightness: Brightness) -> Self {
        brightness.get()
    }
}

/// Dim when idle: once nothing plays and there has been no touch, dial or
/// button input on the Device for `after`, the screen dims to `brightness`
/// (never above the normal brightness, see
/// [`DeviceSettings::dim_brightness`]). Input, a song starting or a new
/// Connected brings it back.
///
/// The delay and the brightness are kept while the rule is off, so that
/// turning it on again finds them as they were.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DimWhenIdle {
    pub enabled: bool,
    pub after: DimDelay,
    pub brightness: Brightness,
}

impl Default for DimWhenIdle {
    /// Off; after 5 minutes, down to 20 %.
    fn default() -> Self {
        Self {
            enabled: false,
            after: Stepped(5),
            brightness: Brightness(Percent(20)),
        }
    }
}

/// Screen off when not Connected: once the Device has not been Connected for
/// `after` (No link counts as not Connected), the screen goes fully off. Input
/// or a new Connected brings it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ScreenOff {
    pub enabled: bool,
    pub after: ScreenOffDelay,
}

impl Default for ScreenOff {
    /// Off; after 30 minutes.
    fn default() -> Self {
        Self {
            enabled: false,
            after: Stepped(30),
        }
    }
}

/// The settings that affect the Device: the Tray app keeps them and sends
/// them after every Handshake and on every change; the Device keeps them in
/// memory only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DeviceSettings {
    /// The brightness of the screen when it is not dimmed.
    pub brightness: Brightness,
    pub dim_when_idle: DimWhenIdle,
    pub screen_off: ScreenOff,
}

impl Default for DeviceSettings {
    /// Full brightness, and both rules off: a Device nobody configured never
    /// dims or goes dark on its own.
    fn default() -> Self {
        Self {
            brightness: Brightness::MAX,
            dim_when_idle: DimWhenIdle::default(),
            screen_off: ScreenOff::default(),
        }
    }
}

impl DeviceSettings {
    /// The brightness the screen dims to: the dim brightness, but never above
    /// the normal brightness, so dimming never makes the screen brighter.
    pub fn dim_brightness(&self) -> Brightness {
        self.dim_when_idle.brightness.min(self.brightness)
    }
}

/// How bright the Device's screen is right now, as the Device app decides it
/// and the Device daemon applies it to the hardware.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Backlight {
    /// On, at this brightness.
    On(Brightness),
    /// Fully off.
    Off,
}

impl Default for Backlight {
    /// Full brightness, as a Device starts.
    fn default() -> Self {
        Self::On(Brightness::MAX)
    }
}
