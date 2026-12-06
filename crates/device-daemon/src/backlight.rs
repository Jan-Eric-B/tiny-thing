//! The backlight: what the Device app chooses is applied to the hardware
//! through a [`BacklightOutput`], and the Device daemon guards it so that a
//! Device app that fails cannot leave the screen dark (ADR-0004, ADR-0006).

use protocol::{Backlight, Brightness, DeviceSettings};
use std::path::PathBuf;
use std::sync::Arc;
use std::{fmt, fs, io};
use tokio::sync::watch;

/// Where the backlight goes: the Device's display.
pub trait BacklightOutput: Send + Sync {
    /// Makes the screen `backlight`.
    fn set(&self, backlight: Backlight);
}

/// A [`BacklightOutput`] that only logs what it is given, for a computer that
/// has no display backlight to drive (the Simulator).
#[derive(Debug, Clone, Copy, Default)]
pub struct LoggingBacklight;

impl BacklightOutput for LoggingBacklight {
    fn set(&self, backlight: Backlight) {
        tracing::info!(?backlight, "backlight");
    }
}

/// The Device's real backlight: the files of the display's backlight in
/// sysfs (`/sys/class/backlight/backlight` on the Car Thing, a
/// `pwm-backlight`), written as root.
///
/// - [`Backlight::On`] writes `bl_power` 0, then `brightness`.
/// - [`Backlight::Off`] writes `bl_power` 4 (`FB_BLANK_POWERDOWN`), which
///   really powers the backlight down; a low duty would leave it glowing. It
///   leaves `brightness` alone, so On writes it again. Nothing here touches
///   DRM or DPMS: blanking the display that way corrupts the panel.
///
/// `brightness` is not a percentage but a step of the PWM table, from 0 to
/// `max_brightness` (160 on the Car Thing, read from the folder each time).
/// A [`Brightness`] of 10 to 100 % is the same share of the steps, rounded
/// to the nearest one: 10 % is step 16, the lowest the screen is usable at,
/// 50 % step 80 and 100 % step 160. The table already follows the eye's
/// response, so no curve is added; a step is never 0, which would be dark.
#[derive(Debug, Clone)]
pub struct SysfsBacklight {
    dir: PathBuf,
}

/// What `bl_power` is set to: `FB_BLANK_UNBLANK` and `FB_BLANK_POWERDOWN`.
const POWER_ON: &str = "0";
const POWER_DOWN: &str = "4";

impl SysfsBacklight {
    /// The backlight whose files are in `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Applies `backlight`, reporting what went wrong. When the panel's power
    /// cannot be set, the brightness is still tried, so the screen comes back
    /// on as far as it can; the first error is the one reported.
    pub fn try_set(&self, backlight: Backlight) -> io::Result<()> {
        match backlight {
            Backlight::Off => self.write("bl_power", POWER_DOWN),
            Backlight::On(brightness) => {
                let power = self.write("bl_power", POWER_ON);
                let step = self
                    .step(brightness)
                    .and_then(|step| self.write("brightness", &step.to_string()));
                power.and(step)
            }
        }
    }

    /// The step of the PWM table that is `brightness` of the screen's range.
    fn step(&self, brightness: Brightness) -> io::Result<u32> {
        let max = fs::read_to_string(self.dir.join("max_brightness"))?;
        let max: u32 = max.trim().parse().map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("max_brightness: {error}"),
            )
        })?;
        let percent = u32::from(brightness.get());
        Ok(((max * percent + 50) / 100).max(1))
    }

    fn write(&self, file: &str, value: &str) -> io::Result<()> {
        fs::write(self.dir.join(file), value)
    }
}

impl BacklightOutput for SysfsBacklight {
    fn set(&self, backlight: Backlight) {
        if let Err(error) = self.try_set(backlight) {
            tracing::warn!(%error, ?backlight, dir = %self.dir.display(), "cannot set the backlight");
        }
    }
}

/// Applies the Device app's backlight to a [`BacklightOutput`], and puts the
/// screen back on whenever the Device app can no longer be trusted with it:
/// when the Device daemon starts ([`restore`](Self::restore)) and whenever the
/// link to the Device app ends ([`on_link`](Self::on_link)).
#[derive(Clone)]
pub(crate) struct BacklightSafety {
    output: Arc<dyn BacklightOutput>,
    /// The settings as the Tray app last sent them; the brightness the
    /// screen comes back at.
    settings: watch::Receiver<Option<DeviceSettings>>,
}

impl fmt::Debug for BacklightSafety {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BacklightSafety").finish_non_exhaustive()
    }
}

impl BacklightSafety {
    pub(crate) fn new(
        output: Arc<dyn BacklightOutput>,
        settings: watch::Receiver<Option<DeviceSettings>>,
    ) -> Self {
        Self { output, settings }
    }

    /// Applies what the Device app chose.
    pub(crate) fn apply(&self, backlight: Backlight) {
        self.output.set(backlight);
    }

    /// Turns the screen on at the brightness of the settings (the default
    /// until a Tray app has sent some).
    pub(crate) fn restore(&self) {
        let settings = self.settings.borrow().unwrap_or_default();
        self.output.set(Backlight::On(settings.brightness));
    }

    /// A guard for one link to the Device app: when it is dropped, however
    /// the link ends (closed, failed or replaced), the screen is restored.
    pub(crate) fn on_link(&self) -> RestoreOnDrop {
        RestoreOnDrop(self.clone())
    }
}

/// Restores the backlight when dropped ([`BacklightSafety::on_link`]).
#[derive(Debug)]
pub(crate) struct RestoreOnDrop(BacklightSafety);

impl Drop for RestoreOnDrop {
    fn drop(&mut self) {
        self.0.restore();
    }
}
