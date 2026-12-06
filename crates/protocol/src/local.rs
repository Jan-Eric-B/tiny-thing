//! Messages over the local socket between the Device daemon and the Device app.
//!
//! They use the same framing as the connection to the Tray app, but no
//! Handshake: both programs run on the same Device.
//!
//! Known gap: because there is no Handshake, the two programs never learn each
//! other's protocol version. A Device app that is older than its Device daemon
//! (an independent rollback of one of them, say) fails to read a new
//! [`DaemonMessage`] variant, and the local socket drops and reconnects until
//! it is the same version again. The same gap let v8's Clock do the same. No
//! fix on the socket itself; a Device app package states the
//! [`LOCAL_PROTOCOL_VERSION`] it was built with, and the Device daemon refuses
//! an App update with another one.

use crate::{
    Artwork, ArtworkId, Backlight, Clock, DeviceSettings, InputAction, NowPlaying, SoftwareVersion,
    Volume,
};
use serde::{Deserialize, Serialize};
use std::fmt;

/// The version of the messages in this module, apart from the protocol
/// version between the Tray app and the Device daemon, so that an App update
/// still fits a Device daemon after a change that touched only that
/// connection. Bump it on every change to the encoding of [`DaemonMessage`]
/// or [`AppMessage`], including the types they carry (such as [`NowPlaying`])
/// and an appended variant, which an older reader fails on.
///
/// 1: as of protocol version 11 (the Device app says when it has drawn).
pub const LOCAL_PROTOCOL_VERSION: LocalProtocolVersion = LocalProtocolVersion(1);

/// A version of the messages between the Device daemon and the Device app
/// ([`LOCAL_PROTOCOL_VERSION`]). A Device app package states the one it was
/// built with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LocalProtocolVersion(pub u32);

impl fmt::Display for LocalProtocolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A message from the Device daemon to the Device app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DaemonMessage {
    /// The current Now Playing; `None` when nothing plays.
    NowPlaying(Option<NowPlaying>),
    /// The computer's current Volume; `None` when it has no output device
    /// or no Tray app has reported it yet.
    Volume(Option<Volume>),
    /// Artwork for Now Playing. Shown while Now Playing names its id; it may
    /// arrive after the Now Playing that names it, or not at all.
    Artwork(Artwork),
    /// The Artwork with this id cannot be had: while Now Playing names it,
    /// the song shows as having no Artwork.
    ArtworkUnavailable(ArtworkId),
    /// Whether the Device is Connected to the Tray app: `true` once a
    /// Handshake has completed, `false` once that connection has ended
    /// (closed, or silent for 3 seconds). Sent at once to every Device app
    /// connection, then on every change.
    Connected(bool),
    /// The computer's Clock, as it is when sent. Kept by the Device daemon
    /// once a Tray app has sent it, also after that connection ends, so a
    /// Device app gets it whenever the Device has been Connected since boot,
    /// and never before.
    Clock(Clock),
    /// The settings that affect the Device, as the Tray app last sent them.
    /// Kept by the Device daemon once a Tray app has sent them, also after
    /// that connection ends, so a Device app gets them whenever the Device
    /// has been Connected since boot, and never before (it starts from the
    /// defaults).
    Settings(DeviceSettings),
}

/// A message from the Device app to the Device daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppMessage {
    /// The user asked for this on the Device; the Device daemon passes it on
    /// to the Tray app.
    Input(InputAction),
    /// The version of this Device app, sent first on every connection. The
    /// Device daemon passes it on to the Tray app as part of the Device
    /// status.
    Version(SoftwareVersion),
    /// How bright the screen is meant to be now: sent on every connection and
    /// whenever the Device app's choice changes. The Device daemon applies it
    /// to the hardware.
    Backlight(Backlight),
    /// One log line of the Device app, as it formats it (without the line
    /// end, at most [`MAX_APP_LOG_LINE`] bytes). The Device daemon keeps it
    /// in its RAM log, tagged `app`, for Save diagnostics. Sent as it is
    /// logged and lossy: when the socket is slow or away the Device app
    /// drops lines rather than hold anything up.
    Log(String),
    /// The Device app has drawn its first frame since it started. Sent once on
    /// every connection: right after that frame, or at once on a connection
    /// made later (after a Device daemon restart, say). The Device daemon
    /// counts it towards the health of a new Device app on trial after an App
    /// update. Appended last, so a Device app from before it simply never
    /// sends it.
    Drawn,
}

/// The most bytes of one [`AppMessage::Log`] line; the Device app cuts longer
/// ones.
pub const MAX_APP_LOG_LINE: usize = 4096;
