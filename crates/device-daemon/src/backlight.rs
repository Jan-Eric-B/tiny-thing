//! The backlight: what the Device app chooses is applied to the hardware
//! through a [`BacklightOutput`], and the Device daemon guards it so that a
//! Device app that fails cannot leave the screen dark (ADR-0004, ADR-0006).

use protocol::{Backlight, DeviceSettings};
use std::fmt;
use std::sync::Arc;
use tokio::sync::watch;

/// Where the backlight goes: the Device's display.
pub trait BacklightOutput: Send + Sync {
    /// Makes the screen `backlight`.
    fn set(&self, backlight: Backlight);
}

/// A [`BacklightOutput`] that only logs what it is given, for a computer that
/// has no display backlight to drive (the Simulator).
///
/// Until ticket 12 (TinyThing on the real Device) this is the only output.
/// Ticket 12 adds one that writes to the display's backlight in sysfs (`Off`
/// is brightness 0, `On(brightness)` a share of the maximum the hardware
/// reports), and the Device app then stops drawing its own dimming overlay,
/// which stands in for the hardware in the Simulator.
#[derive(Debug, Clone, Copy, Default)]
pub struct LoggingBacklight;

impl BacklightOutput for LoggingBacklight {
    fn set(&self, backlight: Backlight) {
        tracing::info!(?backlight, "backlight");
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
