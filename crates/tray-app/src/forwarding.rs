//! Wires the Tray core to Windows: Now Playing from the Windows
//! `MediaSource`, the Volume from the Windows `VolumeControl` and the clock
//! from the Windows `ComputerClock` go through a
//! Tray core [`Connection`] to the Device whenever the Windows `LinkWatcher`
//! sees the Device's USB network, and the Device's input back.

use crate::windows_clock::WindowsClock;
use crate::windows_link::WindowsLinkWatcher;
use crate::windows_media::{StartError, WindowsMediaSource};
use crate::windows_volume::WindowsVolumeControl;
use tokio::sync::oneshot;
use tray_core::Connection;
use tray_core::clock::ComputerClock;
use tray_core::link::LinkWatcher;
use tray_core::media::MediaSource;
use tray_core::volume::VolumeControl;

/// Why forwarding to the Device stopped before Quit.
///
/// The connection to the Device is not among them: it comes back by itself.
/// Neither is the Volume: the Windows `VolumeControl` recovers from Core
/// Audio failures on its own. Each of these needs a restart of the Tray app.
#[derive(Debug, thiserror::Error)]
pub enum Stopped {
    #[error(transparent)]
    Media(StartError),
    #[error("Now Playing from Windows stopped")]
    MediaEnded,
}

impl Stopped {
    /// A short reason for the tray icon's tooltip.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Media(_) => "cannot read Now Playing from Windows",
            Self::MediaEnded => "Now Playing from Windows stopped",
        }
    }
}

/// Keeps `connection` to the Device up, forwarding Now Playing and the
/// Volume and the Device's input back, until `quit` resolves (`Ok`, also
/// when its sender is dropped) or Now Playing from Windows fails. Either way
/// the Windows event handlers are removed before it returns.
pub async fn forward_to_device(
    connection: Connection,
    quit: oneshot::Receiver<()>,
) -> Result<(), Stopped> {
    let media = WindowsMediaSource::start().await.map_err(Stopped::Media)?;
    let volume = WindowsVolumeControl::start().await;
    let link = WindowsLinkWatcher::start(connection.device().ip());
    let outcome = forward(&connection, &link, &media, &volume, &WindowsClock, quit).await;
    tokio::join!(media.stop(), volume.stop(), link.stop());
    outcome
}

/// Runs `connection` until `quit` resolves or `media` stops, whatever state
/// the connection is in: a source that stops is noticed in No link and Link
/// too, not only when a running session ends over it.
async fn forward<L, M, V, C>(
    connection: &Connection,
    link: &L,
    media: &M,
    volume: &V,
    clock: &C,
    quit: oneshot::Receiver<()>,
) -> Result<(), Stopped>
where
    L: LinkWatcher,
    M: MediaSource,
    V: VolumeControl,
    C: ComputerClock,
{
    let mut now_playing = media.now_playing();
    tokio::select! {
        never = connection.run(link, media, volume, clock) => match never {},
        () = async { while now_playing.changed().await.is_ok() {} } => Err(Stopped::MediaEnded),
        _quit = quit => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;
    use std::time::Duration;
    use tray_core::clock::FakeClock;
    use tray_core::link::{FakeLinkWatcher, Link};
    use tray_core::media::FakeMediaSource;
    use tray_core::volume::FakeVolumeControl;

    #[tokio::test]
    async fn forwarding_stops_when_now_playing_stops_even_without_a_link() {
        // Never tried: there is no link.
        let connection = Connection::new(
            SocketAddr::from(([127, 0, 0, 1], 9)),
            tray_core::settings::DeviceSettings::default(),
        );
        let link = FakeLinkWatcher::new(Link::Absent);
        let media = FakeMediaSource::new();
        let volume = FakeVolumeControl::default();
        let (_quit, quit_requested) = oneshot::channel();
        let clock = FakeClock::default();
        let forwarding = forward(&connection, &link, &media, &volume, &clock, quit_requested);

        media.stop();
        let stopped = tokio::time::timeout(Duration::from_secs(5), forwarding)
            .await
            .expect("still forwarding after Now Playing stopped");

        assert!(matches!(stopped, Err(Stopped::MediaEnded)), "{stopped:?}");
    }
}
