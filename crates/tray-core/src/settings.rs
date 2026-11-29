//! The settings that affect the Device, and the file that keeps them between
//! runs of the Tray app.
//!
//! The settings themselves ([`DeviceSettings`]) are the protocol's: they are
//! what the Tray app sends to the Device after every Handshake, and every
//! value in them is range-checked when it is read, from the wire and from the
//! file alike.

pub use protocol::{
    Backlight, Brightness, DeviceSettings, DimDelay, DimWhenIdle, ScreenOff, ScreenOffDelay,
};

use serde::Deserialize;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// The file the Device settings are kept in, as JSON, at a path the caller
/// names (the Tray app's own folder).
#[derive(Debug, Clone)]
pub struct SettingsFile {
    path: PathBuf,
}

impl SettingsFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Where the settings are kept.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The settings in the file. A missing file gives the defaults (nothing
    /// was ever saved), and so does a field missing from the file (an older
    /// or newer shape of it). A file that is not settings (not JSON, a value
    /// out of range) gives the defaults too, so the Tray app starts either
    /// way, and is kept aside as the file's name with `.bad` added
    /// (`settings.json.bad`), replacing an earlier one, so it can be looked
    /// at and is not overwritten by the next save. A file that cannot be
    /// read at all (locked by a virus scanner, say) gives the defaults and
    /// stays where it is: it may be fine.
    pub fn load(&self) -> DeviceSettings {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                tracing::debug!(path = %self.path.display(), "no settings file; using the defaults");
                return DeviceSettings::default();
            }
            Err(error) => {
                tracing::warn!(path = %self.path.display(), %error, "cannot read the settings file; using the defaults and leaving the file alone");
                return DeviceSettings::default();
            }
        };
        match serde_json::from_slice::<Stored>(&bytes) {
            Ok(stored) => stored.into(),
            Err(error) => {
                tracing::warn!(path = %self.path.display(), %error, "the settings file is not valid; using the defaults");
                self.keep_aside();
                DeviceSettings::default()
            }
        }
    }

    /// Saves `settings`, making the folder if it is not there yet. Written to
    /// a temporary file next to the real one, which is then renamed over it,
    /// so a crash or a full disk never leaves half a file: the file is the
    /// old settings or the new, whole.
    ///
    /// The temporary file has one fixed name, so saves must not overlap: the
    /// caller serializes them (the Tray app's `SettingsStore` does, behind a
    /// lock).
    pub fn save(&self, settings: &DeviceSettings) -> io::Result<()> {
        if let Some(folder) = self
            .path
            .parent()
            .filter(|folder| !folder.as_os_str().is_empty())
        {
            fs::create_dir_all(folder)?;
        }
        let temporary = self.sibling(".tmp");
        let written =
            write_whole(&temporary, settings).and_then(|()| fs::rename(&temporary, &self.path));
        if written.is_err() {
            // Best effort: the error that matters is the one returned.
            let _ = fs::remove_file(&temporary);
        }
        written
    }

    /// Moves the file to `settings.json.bad`.
    fn keep_aside(&self) {
        let aside = self.sibling(".bad");
        match fs::rename(&self.path, &aside) {
            Ok(()) => {
                tracing::info!(aside = %aside.display(), "kept the unreadable settings file aside")
            }
            Err(error) => {
                tracing::warn!(%error, aside = %aside.display(), "cannot keep the unreadable settings file aside")
            }
        }
    }

    /// The file's path with `suffix` added to its name.
    fn sibling(&self, suffix: &str) -> PathBuf {
        let mut name = OsString::from(self.path.as_os_str());
        name.push(suffix);
        PathBuf::from(name)
    }
}

/// Writes `settings` as JSON to a new file at `path` and makes sure they
/// reach the disk before the caller renames it into place.
fn write_whole(path: &Path, settings: &DeviceSettings) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(settings).map_err(io::Error::other)?;
    let mut file = fs::File::create(path)?;
    file.write_all(&json)?;
    file.write_all(b"\n")?;
    file.sync_all()
}

/// The shape of the file when read: [`DeviceSettings`] with a default for
/// every field the file lacks.
#[derive(Deserialize)]
#[serde(default)]
struct Stored {
    brightness: Brightness,
    dim_when_idle: DimWhenIdle,
    screen_off: ScreenOff,
}

impl Default for Stored {
    fn default() -> Self {
        DeviceSettings::default().into()
    }
}

impl From<DeviceSettings> for Stored {
    fn from(settings: DeviceSettings) -> Self {
        let DeviceSettings {
            brightness,
            dim_when_idle,
            screen_off,
        } = settings;
        Self {
            brightness,
            dim_when_idle,
            screen_off,
        }
    }
}

impl From<Stored> for DeviceSettings {
    fn from(stored: Stored) -> Self {
        let Stored {
            brightness,
            dim_when_idle,
            screen_off,
        } = stored;
        Self {
            brightness,
            dim_when_idle,
            screen_off,
        }
    }
}
