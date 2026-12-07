//! What the Tray app tells a user about the Car Thing that is plugged in.
//!
//! This is data, not wording: the Tray app words it (the guidance, the
//! notification and the tooltip).

use crate::usb::{CarThing, OldFirmware, UsbDevices, classify};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until};

/// The pinned flashthing-cli version a Flash uses (the build VM's
/// `FLASHTHING_VERSION` in `os/scripts/host-setup.sh` is this with a `v`).
pub const FLASHTHING_VERSION: &str = "0.6.0";

/// The SHA-256 of `flashthing-cli-windows-x86_64.exe` of [`FLASHTHING_VERSION`].
pub const FLASHTHING_WINDOWS_SHA256: &str =
    "9791ab9d1493dbc1e9376dc286a17cee929a6cd99dea0ed1515b16bc6c8f8e32";

/// How long a vanished Car Thing is still counted as there: during a Flash
/// it reconnects several times, and flashthing alone waits 5 seconds after
/// each reset before Windows lists it again.
pub const SETTLE: Duration = Duration::from_secs(12);

/// What a user should do next about the plugged-in Car Thing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guidance {
    /// The Car Thing runs other firmware: put it into recovery mode.
    EnterRecoveryMode { firmware: OldFirmware },
    /// The Car Thing is in recovery mode: Flash it with the pinned
    /// flashthing-cli ([`FLASHTHING_VERSION`]).
    Flash,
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
            Self::Flash => GuidanceKind::Flash,
        }
    }

    /// The guidance for a Car Thing in this state; a TinyThing needs none,
    /// and an undecided one gets none until it is decided.
    pub fn for_car_thing(car_thing: CarThing) -> Option<Self> {
        match car_thing {
            CarThing::OldFirmware(firmware) => Some(Self::EnterRecoveryMode { firmware }),
            CarThing::RecoveryMode => Some(Self::Flash),
            CarThing::TinyThing | CarThing::Undecided => None,
        }
    }
}

/// Follows the USB devices and holds the Car Thing they show, settled: a Car
/// Thing appearing, or changing state, counts at once; one that vanishes
/// counts as gone only after [`SETTLE`] without any Car Thing, so a reconnect
/// inside that time changes nothing. The guidance it calls for is
/// [`Guidance::for_car_thing`].
///
/// Follows until it is dropped. The channel stays open for as long as the
/// `GuidanceWatch` lives, even if the USB devices are no longer followed.
pub struct GuidanceWatch {
    car_thing: Arc<watch::Sender<Option<CarThing>>>,
    task: JoinHandle<()>,
}

impl GuidanceWatch {
    /// Starts following `devices`. Must run inside a Tokio runtime.
    pub fn start(devices: &impl UsbDevices) -> Self {
        let mut devices = devices.devices();
        // The devices already there count as a change.
        devices.mark_changed();
        let car_thing = Arc::new(watch::Sender::new(None));
        let published = Arc::clone(&car_thing);
        let task = tokio::spawn(async move {
            let mut forget_at: Option<Instant> = None;
            loop {
                tokio::select! {
                    changed = devices.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        match classify(&devices.borrow_and_update()) {
                            Some(found) => {
                                forget_at = None;
                                published.send_if_modified(|seen| {
                                    let changed = *seen != Some(found);
                                    *seen = Some(found);
                                    changed
                                });
                            }
                            None if forget_at.is_none() && published.borrow().is_some() => {
                                forget_at = Some(Instant::now() + SETTLE);
                            }
                            None => {}
                        }
                    }
                    () = sleep_until(forget_at.unwrap_or_else(Instant::now)), if forget_at.is_some() => {
                        forget_at = None;
                        published.send_replace(None);
                    }
                }
            }
        });
        Self { car_thing, task }
    }

    /// The settled Car Thing as it changes; `None` while there is none.
    pub fn car_thing(&self) -> watch::Receiver<Option<CarThing>> {
        self.car_thing.subscribe()
    }
}

impl Drop for GuidanceWatch {
    fn drop(&mut self) {
        self.task.abort();
    }
}
