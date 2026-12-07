//! What the Tray app tells a user about the Car Thing that is plugged in.
//!
//! This is data, not wording: the Tray app words it.

use crate::usb::{CarThing, OldFirmware, UsbDevices, classify};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{Instant, sleep_until};

/// The pinned flashthing-cli version a Flash uses (the build VM's
/// `FLASHTHING_VERSION` in `os/scripts/host-setup.sh` is this with a `v`).
pub const FLASHTHING_VERSION: &str = "0.6.0";

/// The SHA-256 of `flashthing-cli-windows-x86_64.exe` of [`FLASHTHING_VERSION`].
pub const FLASHTHING_WINDOWS_SHA256: &str =
    "9791ab9d1493dbc1e9376dc286a17cee929a6cd99dea0ed1515b16bc6c8f8e32";

/// The file of the system image to flash, as the build produces it.
pub const IMAGE_FILE: &str = "tinything-dev-image-superbird-flashthing.zip";

/// What to say about the backup before a Flash.
pub const BACKUP_NOTE: &str = "A Flash replaces the Car Thing's stock firmware, which cannot be brought back to life. A Flash can always be repeated from recovery mode. Keeping the env partition with superbird-tool first is optional (see the README).";

/// How long a vanished Car Thing keeps its guidance: in recovery mode the
/// device reconnects several times during a Flash.
pub const SETTLE: Duration = Duration::from_secs(3);

/// What a user should do next about the plugged-in Car Thing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Guidance {
    /// The Car Thing runs other firmware: put it into recovery mode.
    EnterRecoveryMode { firmware: OldFirmware },
    /// The Car Thing is in recovery mode: Flash it.
    Flash {
        flashthing_version: &'static str,
        flashthing_sha256: &'static str,
        image_file: &'static str,
        backup_note: &'static str,
    },
}

/// Which step [`Guidance`] is at, whatever the details.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GuidanceKind {
    EnterRecoveryMode,
    Flash,
}

impl Guidance {
    pub fn kind(&self) -> GuidanceKind {
        match self {
            Self::EnterRecoveryMode { .. } => GuidanceKind::EnterRecoveryMode,
            Self::Flash { .. } => GuidanceKind::Flash,
        }
    }

    /// The guidance for a Car Thing in this state; a TinyThing needs none.
    pub fn for_car_thing(car_thing: CarThing) -> Option<Self> {
        match car_thing {
            CarThing::OldFirmware(firmware) => Some(Self::EnterRecoveryMode { firmware }),
            CarThing::RecoveryMode => Some(Self::Flash {
                flashthing_version: FLASHTHING_VERSION,
                flashthing_sha256: FLASHTHING_WINDOWS_SHA256,
                image_file: IMAGE_FILE,
                backup_note: BACKUP_NOTE,
            }),
            CarThing::TinyThing => None,
        }
    }
}

/// Follows the USB devices and holds the guidance they call for.
pub struct GuidanceWatch(());

impl GuidanceWatch {
    /// The guidance as it changes. A Car Thing appearing, or changing state,
    /// updates it at once; it clears only after [`SETTLE`] without a Car
    /// Thing that calls for guidance, so a reconnect inside that time keeps it.
    ///
    /// Follows `devices` until every receiver is dropped.
    pub fn start(devices: &impl UsbDevices) -> watch::Receiver<Option<Guidance>> {
        let mut devices = devices.devices();
        // The devices already there count as a change.
        devices.mark_changed();
        let (guidance, receiver) = watch::channel(None);
        tokio::spawn(async move {
            let mut clear_at: Option<Instant> = None;
            loop {
                tokio::select! {
                    changed = devices.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let wanted = classify(&devices.borrow_and_update()).and_then(Guidance::for_car_thing);
                        match wanted {
                            Some(wanted) => {
                                clear_at = None;
                                guidance.send_if_modified(|shown| {
                                    let changed = shown.as_ref() != Some(&wanted);
                                    if changed {
                                        *shown = Some(wanted);
                                    }
                                    changed
                                });
                            }
                            None if clear_at.is_none() && guidance.borrow().is_some() => {
                                clear_at = Some(Instant::now() + SETTLE);
                            }
                            None => {}
                        }
                    }
                    () = sleep_until(clear_at.unwrap_or_else(Instant::now)), if clear_at.is_some() => {
                        clear_at = None;
                        guidance.send_replace(None);
                    }
                    () = guidance.closed() => break,
                }
            }
        });
        receiver
    }
}
