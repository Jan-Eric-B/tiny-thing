//! The Tray core: all logic of the Tray app, with no UI and no platform code.
//!
//! The operating system reaches the Tray core only through the interfaces in
//! [`media`], [`volume`], [`clock`] and [`link`]; the Device is reached through a
//! [`Session`] with the Device daemon (ADR-0003: the Device listens, the Tray
//! app connects), which a [`Connection`] starts again whenever one ends.

pub mod announce;
pub mod app_update;
mod artwork;
mod artwork_supply;
pub mod clock;
mod connection;
mod delivery;
mod device_info;
mod device_logs;
pub mod diagnostics;
pub mod guidance;
pub mod link;
pub mod log_files;
pub mod media;
pub mod os_update;
pub mod self_update;
mod session;
pub mod settings;
mod update_channel;
mod update_run;
pub mod usb;
pub mod volume;

pub use connection::{Connection, ConnectionState, LinkReason, RETRY_DELAY};
pub use device_info::DeviceInfo;
pub use device_logs::{LOGS_TIMEOUT, LogRequester, LogsUnavailable};
pub use session::{CONNECT_TIMEOUT, ConnectError, NOTHING_PLAYING_HOLD, Session, SessionError};
pub use update_run::OS_UPDATE_QUIET;

use protocol::SoftwareVersion;

/// The version of this Tray app, stated in the Handshake.
pub const TRAY_APP_VERSION: SoftwareVersion = SoftwareVersion::from_parts(
    env!("CARGO_PKG_VERSION_MAJOR"),
    env!("CARGO_PKG_VERSION_MINOR"),
    env!("CARGO_PKG_VERSION_PATCH"),
);
