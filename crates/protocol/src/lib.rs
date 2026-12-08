//! Everything that travels between the Tray app and the Device daemon, and
//! between the Device daemon and the Device app.
//!
//! Callers send and receive typed messages with [`MessageWriter`] and
//! [`MessageReader`], never bytes. On the wire every message is one frame: a
//! 4-byte big-endian payload length followed by the postcard encoding of the
//! message.
//!
//! A connection between the Tray app and the Device daemon starts with the
//! [`Handshake`], exchanged over the same reader and writer that carry the
//! messages afterwards; then the Tray app sends [`TrayMessage`]s and the
//! Device daemon sends [`DeviceMessage`]s, among them a heartbeat every
//! second, so that each side notices when the other is gone ([`Silence`]).
//! The Device daemon and the Device app talk over a local socket with the
//! messages in [`local`].
//!
//! When the two sides of a Handshake speak different protocol versions, no
//! session starts, but both may go on with the update channel: a small,
//! frozen protocol of its own ([`TrayUpdateMessage`], [`DeviceUpdateMessage`])
//! that still carries Device updates, so a newer Tray app can always update an
//! older Device (ADR-0009).

mod aged;
mod artwork;
mod clock;
mod frame;
mod handshake;
mod heartbeat;
pub mod local;
mod logs;
mod message;
mod percent;
mod progress;
mod settings;
mod status;
mod update_channel;
mod version;

pub use aged::Aged;
pub use artwork::{
    ARTWORK_BOX, Artwork, ArtworkError, ArtworkId, CONTROL_CIRCLE_WHITE_ALPHA, Image, ImageError,
    Rgb, RgbPixels, SCREEN_HEIGHT, SCREEN_WIDTH,
};
pub use clock::{
    Clock, ClockError, DateText, HourCycle, MAX_DATE_TEXT, MAX_DATES, MAX_UTC_OFFSET, TimeOfDay,
    UtcOffset,
};
pub use frame::{FrameError, MAX_FRAME_LEN, MessageReader, MessageWriter};
pub use handshake::{Exchanged, HANDSHAKE_TIMEOUT, Handshake, HandshakeError, MismatchedPeer};
pub use heartbeat::{HEARTBEAT_INTERVAL, SILENT_INTERVALS, Silence, heartbeats};
pub use logs::{
    CrashReport, CrashReportError, DeviceLogs, LogsAssembler, LogsError, LogsPart, LogsPartTooLong,
    MAX_CRASH_REPORT_LEN, MAX_CRASH_REPORT_NAME, MAX_CRASH_REPORTS, MAX_LOGS_PART_TEXT,
    MAX_LOGS_TOTAL,
};
pub use message::{DeviceMessage, InputAction, NowPlaying, PlaybackState, TrayMessage, Volume};
pub use percent::{AbovePercentRange, Percent};
pub use progress::{MAX_DURATION, OutOfRateRange, PlaybackRate, Progress, ProgressError};
pub use settings::{
    Backlight, Brightness, BrightnessError, DeviceSettings, DimDelay, DimWhenIdle, Minutes,
    MinutesError, ScreenOff, ScreenOffDelay, Stepped, SteppedError,
};
pub use status::DeviceStatus;
pub use update_channel::{
    AppUpdateState, DeviceUpdateMessage, FIRST_WITH_UPDATE_CHANNEL, FallbackReason, ImageKind,
    MAX_PACKAGE_HEAD, MAX_UPDATE_CHUNK, OsIdentity, OsUpdateState, PackageHead, PackageIdentity,
    RefusedReason, RollbackReason, Sha256Hash, Slot, TooLong, TrayUpdateMessage,
    UPDATE_CHANNEL_VERSION, UpdateChannelVersion, UpdateChunk, UpdatePart, UpdateStatus,
};
pub use version::{NotASoftwareVersion, PROTOCOL_VERSION, ProtocolVersion, SoftwareVersion};

/// The TCP port the Device daemon listens on for the Tray app.
pub const DEVICE_PORT: u16 = 47_800;

/// The loopback port the Device daemon listens on for the Device app.
pub const LOCAL_APP_PORT: u16 = 47_801;
