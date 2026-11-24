//! The Device's USB network, as the operating system sees it.

mod fake;

pub use fake::FakeLinkWatcher;

use tokio::sync::watch;

/// Whether the computer sees the USB network connection to the Device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Link {
    /// The USB network to the Device is up: the Tray core tries to connect.
    Present,
    /// No USB network to the Device: the Tray core does not try to connect.
    Absent,
}

/// Notices the Device's USB network appearing and disappearing, behind an
/// interface so the Tray core runs without a real operating system. Each
/// platform implements it.
pub trait LinkWatcher: Send + Sync {
    /// The link as it changes: the receiver always holds the latest value.
    ///
    /// The channel stays open for as long as the `LinkWatcher` lives.
    fn link(&self) -> watch::Receiver<Link>;
}
