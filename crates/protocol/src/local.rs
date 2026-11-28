//! Messages over the local socket between the Device daemon and the Device app.
//!
//! They use the same framing as the connection to the Tray app, but no
//! Handshake: both programs run on the same Device.

use crate::{Artwork, ArtworkId, Clock, InputAction, NowPlaying, Volume};
use serde::{Deserialize, Serialize};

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
}

/// A message from the Device app to the Device daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppMessage {
    /// The user asked for this on the Device; the Device daemon passes it on
    /// to the Tray app.
    Input(InputAction),
}
