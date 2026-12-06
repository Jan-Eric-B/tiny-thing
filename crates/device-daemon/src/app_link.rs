//! The local socket to the Device app.

use crate::app_update::{LinkEvent, health::LinkGuard};
use crate::{
    Arrived, ArtworkNews, NOT_CONNECTED_HOLD, State, StateView, backlight::BacklightSafety,
    newest_connection,
};
use protocol::local::{AppMessage, DaemonMessage};
use protocol::{FrameError, InputAction, MessageReader, MessageWriter};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio::time::Instant;

#[derive(Debug, thiserror::Error)]
enum AppLinkError {
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error("the Device daemon's state is gone")]
    StateClosed,
}

/// Serves the Device app for as long as it runs; the newest connection wins.
/// Input actions from the Device app go to `inputs`, the backlight it chooses
/// to `backlight`, which also puts the screen back on when a connection ends.
pub(crate) async fn serve(
    listener: TcpListener,
    state: State,
    inputs: broadcast::Sender<InputAction>,
    backlight: BacklightSafety,
) {
    newest_connection::serve(listener, "Device app", |stream| {
        handle(stream, state.clone(), inputs.clone(), backlight.clone())
    })
    .await;
}

async fn handle(
    stream: TcpStream,
    state: State,
    inputs: broadcast::Sender<InputAction>,
    backlight: BacklightSafety,
) -> Result<(), AppLinkError> {
    // Dropped however this ends, also when a new connection aborts it.
    let _link = backlight.on_link();
    let _lifetime = LinkLifetime(Instant::now());
    // Published as ended however this ends, for an App update's trial.
    let link = state.health.opened();
    let (read, write) = stream.into_split();
    let mut reader = MessageReader::new(read);
    let mut writer = MessageWriter::new(write);
    tokio::select! {
        result = send_to_app(&mut writer, state.subscribe()) => result,
        result = receive_from_app(&mut reader, &inputs, &state, &backlight, &link) => result,
    }
}

/// Logs, at warn, that the Device app link ended and how long it lived, when
/// dropped (however the link ends). A Device app the watchdog kills leaves
/// no Crash report, so this line in the Device log is its trace; a link that
/// keeps ending after a few seconds is a Device app that keeps failing.
struct LinkLifetime(Instant);

impl Drop for LinkLifetime {
    fn drop(&mut self) {
        tracing::warn!(
            lived_ms = self.0.elapsed().as_millis(),
            "Device app link ended"
        );
    }
}

/// Sends the current state at once, then every change. Whether the Device is
/// Connected goes out only when it changes, not each time a new Tray app
/// connection replaces the one before; and that it is no longer Connected
/// only once that has lasted [`NOT_CONNECTED_HOLD`], so the gap while a new
/// connection replaces the old one never reaches the Device app.
async fn send_to_app(
    writer: &mut MessageWriter<OwnedWriteHalf, DaemonMessage>,
    mut state: StateView,
) -> Result<(), AppLinkError> {
    state.now_playing.mark_changed();
    state.volume.mark_changed();
    state.artwork.mark_changed();
    state.sessions.mark_changed();
    state.clock.mark_changed();
    state.settings.mark_changed();
    let mut told_connected = None;
    // While `holding`, runs out when not Connected has lasted the hold.
    let mut held = std::pin::pin!(tokio::time::sleep(NOT_CONNECTED_HOLD));
    let mut holding = false;
    loop {
        let message = tokio::select! {
            changed = state.sessions.changed() => {
                changed.map_err(|_| AppLinkError::StateClosed)?;
                let connected = *state.sessions.borrow_and_update() > 0;
                if connected {
                    holding = false;
                } else if told_connected == Some(true) {
                    // Told only if it lasts.
                    if !holding {
                        holding = true;
                        held.as_mut().reset(Instant::now() + NOT_CONNECTED_HOLD);
                    }
                    continue;
                }
                if told_connected == Some(connected) {
                    continue;
                }
                told_connected = Some(connected);
                DaemonMessage::Connected(connected)
            }
            () = held.as_mut(), if holding => {
                holding = false;
                told_connected = Some(false);
                DaemonMessage::Connected(false)
            }
            changed = state.now_playing.changed() => {
                changed.map_err(|_| AppLinkError::StateClosed)?;
                DaemonMessage::NowPlaying(state.now_playing.borrow_and_update().as_ref().map(Arrived::now))
            }
            changed = state.clock.changed() => {
                changed.map_err(|_| AppLinkError::StateClosed)?;
                match state.clock.borrow_and_update().as_ref().map(Arrived::now) {
                    Some(clock) => DaemonMessage::Clock(clock),
                    None => continue,
                }
            }
            changed = state.settings.changed() => {
                changed.map_err(|_| AppLinkError::StateClosed)?;
                match *state.settings.borrow_and_update() {
                    Some(settings) => DaemonMessage::Settings(settings),
                    None => continue,
                }
            }
            changed = state.volume.changed() => {
                changed.map_err(|_| AppLinkError::StateClosed)?;
                DaemonMessage::Volume(*state.volume.borrow_and_update())
            }
            changed = state.artwork.changed() => {
                changed.map_err(|_| AppLinkError::StateClosed)?;
                // Cheap: the images are shared, not copied.
                match state.artwork.borrow_and_update().clone() {
                    Some(ArtworkNews::Here(artwork)) => DaemonMessage::Artwork(artwork),
                    Some(ArtworkNews::Unavailable(id)) => DaemonMessage::ArtworkUnavailable(id),
                    None => continue,
                }
            }
        };
        writer.send(&message).await?;
    }
}

/// Passes the Device app's input actions on to the Tray app link, its version
/// on to the Device status, its log lines into the Device's logs, and applies
/// the backlight it chooses. Its version and that it has drawn go to the
/// health feed as well, under `link`.
async fn receive_from_app(
    reader: &mut MessageReader<OwnedReadHalf, AppMessage>,
    inputs: &broadcast::Sender<InputAction>,
    state: &State,
    backlight: &BacklightSafety,
    link: &LinkGuard,
) -> Result<(), AppLinkError> {
    while let Some(message) = reader.recv().await? {
        match message {
            AppMessage::Version(version) => {
                tracing::info!(%version, "Device app version");
                link.publish(LinkEvent::Version(link.id(), version));
                state.status.send_if_modified(|status| {
                    let changed = status.app_version != Some(version);
                    status.app_version = Some(version);
                    changed
                });
            }
            AppMessage::Backlight(requested) => backlight.apply(requested),
            AppMessage::Log(line) => state.logs.push_app_line(&line),
            AppMessage::Drawn => {
                tracing::info!("Device app drew its first frame");
                link.publish(LinkEvent::Drawn(link.id()));
            }
            AppMessage::Input(action) => {
                tracing::debug!(?action, "input action from the Device app");
                if inputs.send(action).is_err() {
                    tracing::info!(?action, "no Tray app connected; input action dropped");
                }
            }
        }
    }
    Ok(())
}
