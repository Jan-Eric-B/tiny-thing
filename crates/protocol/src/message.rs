use crate::{
    Artwork, ArtworkId, Clock, DeviceSettings, DeviceStatus, LogsPart, Percent, Progress,
    UpdatePart,
};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// What the operating system reports as Now Playing, as far as the Device
/// needs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NowPlaying {
    pub title: String,
    pub artist: String,
    pub playback: PlaybackState,
    /// The Artwork that goes with it; `None` when the Media session supplies
    /// none. The Device asks for Artwork it does not have
    /// ([`DeviceMessage::MissingArtwork`]).
    pub artwork: Option<ArtworkId>,
    /// Where playback is in the song; `None` when the Media session reports
    /// no duration (a live stream, say), and the Device shows no progress.
    pub progress: Option<Progress>,
}

impl NowPlaying {
    /// Now Playing as it is `elapsed` after this one was sent: the position
    /// moved on while playing ([`Progress::position_after`]).
    #[must_use]
    pub fn aged(mut self, elapsed: Duration) -> Self {
        self.progress = self
            .progress
            .map(|progress| progress.after(elapsed, self.playback));
        self
    }
}

/// Whether Now Playing is playing or paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlaybackState {
    Playing,
    /// Anything that is not playing: paused, stopped, or between songs.
    Paused,
}

/// What a user asks for on the Device, whichever input they used (dial,
/// button or touch). The Device app sends it to the Device daemon, which
/// passes it on to the Tray app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum InputAction {
    /// Play if paused, pause if playing.
    PlayPause,
    /// Go to the previous song.
    Previous,
    /// Go to the next song.
    Next,
    /// Turn the Volume up by one step (one click of the dial clockwise).
    /// The Tray app decides how large a step is.
    VolumeUp,
    /// Turn the Volume down by one step (one click of the dial
    /// counter-clockwise).
    VolumeDown,
    /// Go to this position in the song. Absolute, so a seek lands where the
    /// user tapped however far the song has moved on meanwhile, and a seek
    /// that arrives twice lands in the same place.
    Seek(Duration),
}

/// The computer's Volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Volume {
    /// The level.
    pub level: Percent,
    /// Whether the computer is muted. The level stays what it was.
    pub muted: bool,
}

/// A message from the Tray app to the Device daemon, after the Handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrayMessage {
    /// The current Now Playing; `None` when nothing plays.
    NowPlaying(Option<NowPlaying>),
    /// The current Volume; `None` when the computer has no output device.
    Volume(Option<Volume>),
    /// The Artwork the Device asked for. Sent only on request, so an image
    /// the Device keeps is not sent again.
    Artwork(Artwork),
    /// The Artwork the Device asked for cannot be made (the image the Media
    /// session supplied cannot be read). The Device shows the song without
    /// Artwork rather than waiting for it.
    ArtworkUnavailable(ArtworkId),
    /// The computer's Clock: sent first after the Handshake, then whenever
    /// the Device would otherwise show something else than the computer (a
    /// change of time zone, daylight saving time, 12/24 h setting or date
    /// text, or the computer's clock set).
    Clock(Clock),
    /// The settings that affect the Device: sent right after the Clock
    /// following every Handshake, then on every change. The Tray app keeps
    /// them; the Device keeps them in memory only.
    Settings(DeviceSettings),
    /// The Tray app asks for the Device's logs, for Save diagnostics. The
    /// Device answers with [`DeviceMessage::Logs`].
    RequestLogs,
    /// A part of a Device update: the same parts as over the update channel
    /// after a protocol version mismatch (ADR-0009). Sent last in the Tray
    /// app's sending loop, so the heartbeats go out between the chunks; the
    /// outcome shows in the Device status.
    Update(UpdatePart),
    /// The Tray app is still there ([`heartbeats`](crate::heartbeats)).
    Heartbeat,
}

/// A message from the Device daemon to the Tray app, after the Handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceMessage {
    /// The user asked for this on the Device.
    Input(InputAction),
    /// The Device does not have the Artwork of the current Now Playing.
    MissingArtwork(ArtworkId),
    /// What the Device daemon knows about the Device beyond its own version:
    /// sent right after the Handshake, then on every change.
    Status(DeviceStatus),
    /// A part of the Device's logs, the answer to [`TrayMessage::RequestLogs`]:
    /// pieces of text, the crash reports, then the end. Each part is a message
    /// of its own (at most about 64 KiB), so the heartbeats go out between them.
    Logs(LogsPart),
    /// The Device daemon is still there ([`heartbeats`](crate::heartbeats)).
    Heartbeat,
}
