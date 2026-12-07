//! The connection to the Tray app.

use crate::logs::{Answering, LogStream};
use crate::update_receiver::UpdateReceiver;
use crate::{Arrived, ArtworkNews, DEVICE_DAEMON_VERSION, State, newest_connection};
use protocol::{
    ArtworkId, DeviceMessage, DeviceStatus, DeviceUpdateMessage, Exchanged, FrameError, Handshake,
    HandshakeError, InputAction, LogsPart, MessageReader, MessageWriter, SILENT_INTERVALS, Silence,
    TrayMessage, TrayUpdateMessage, UpdateStatus,
};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{broadcast, mpsc, watch};

/// How many requests for Artwork may wait to go out to the Tray app. The
/// Device asks at most once per Now Playing, so this fills up only when the
/// Tray app sends Now Playing faster than it reads; requests beyond it are
/// dropped and made again when that Artwork plays next.
const ARTWORK_REQUEST_QUEUE: usize = 4;

#[derive(Debug, thiserror::Error)]
enum TrayLinkError {
    #[error("Handshake failed: {0}")]
    Handshake(#[from] HandshakeError),
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error("the Tray app has been silent for {SILENT_INTERVALS} heartbeat intervals")]
    Silent,
    #[error("the Device daemon's state is gone")]
    StateClosed,
}

/// Serves the Tray app for as long as it runs; the newest connection wins.
/// What the Tray app reports goes to `state`; input actions sent to `inputs`
/// go to the Tray app.
pub(crate) async fn serve(
    listener: TcpListener,
    state: State,
    inputs: broadcast::Sender<InputAction>,
) {
    newest_connection::serve(listener, "Tray app", |stream| {
        // Subscribed on accept, so input actions count from the moment the
        // Tray app connects; earlier ones are not replayed.
        handle(stream, state.clone(), inputs.subscribe())
    })
    .await;
}

async fn handle(
    stream: TcpStream,
    state: State,
    inputs: broadcast::Receiver<InputAction>,
) -> Result<(), TrayLinkError> {
    let (read, write) = stream.into_split();
    let mut reader = MessageReader::new(read);
    let mut writer = MessageWriter::new(write);
    let tray = match Handshake::current(DEVICE_DAEMON_VERSION)
        .exchange(&mut reader, &mut writer)
        .await?
    {
        Exchanged::Session(handshake) => handshake,
        // Always served (ADR-0009): the Tray app decides whether to update.
        Exchanged::UpdateChannel(peer) => {
            tracing::info!(
                tray_protocol = %peer.protocol_version,
                tray_version = %peer.software_version,
                update_channel = %peer.update_channel,
                "protocol version mismatch; serving the update channel"
            );
            return serve_update_channel(reader.retype(), writer.retype(), &state).await;
        }
    };
    tracing::info!(tray_version = %tray.software_version, "Handshake with the Tray app complete");
    let _connected = state.connected();

    // Never waited on (`try_send`), so reading from the Tray app never waits
    // for writing to it: with both sides waiting to write, neither would
    // read.
    let (missing, missing_artwork) = mpsc::channel(ARTWORK_REQUEST_QUEUE);
    // One answer to a request for the logs at a time ([`Answering`]).
    let (collected, logs_ready) = mpsc::channel(1);
    let answering = Arc::new(AtomicBool::new(false));
    // Dropped with the connection, which abandons a transfer under way.
    let mut updates = UpdateReceiver::new(
        state.app_updates.clone(),
        state.os_updates.clone(),
        state.status.clone(),
    );
    tokio::select! {
        result = send_to_tray(&mut writer, inputs, missing_artwork, logs_ready, state.status.subscribe()) => result,
        result = receive_from_tray(&mut reader, &state, missing, collected, answering, &mut updates) => result,
    }
}

/// Serves the update channel after a protocol version mismatch (ADR-0009):
/// the update status at once and on every change, a heartbeat every second,
/// and the parts of Device updates, until the Tray app closes the connection
/// or falls silent. The Device is not Connected meanwhile.
async fn serve_update_channel(
    mut reader: MessageReader<OwnedReadHalf, TrayUpdateMessage>,
    mut writer: MessageWriter<OwnedWriteHalf, DeviceUpdateMessage>,
    state: &State,
) -> Result<(), TrayLinkError> {
    // Dropped with the connection, which abandons a transfer under way.
    let mut updates = UpdateReceiver::new(
        state.app_updates.clone(),
        state.os_updates.clone(),
        state.status.clone(),
    );
    tokio::select! {
        result = send_update_status(&mut writer, state.status.subscribe()) => result,
        result = receive_updates(&mut reader, &mut updates) => result,
    }
}

async fn send_update_status(
    writer: &mut MessageWriter<OwnedWriteHalf, DeviceUpdateMessage>,
    mut status: watch::Receiver<DeviceStatus>,
) -> Result<(), TrayLinkError> {
    let mut heartbeats = protocol::heartbeats();
    let mut sent: Option<UpdateStatus> = None;
    status.mark_changed();
    loop {
        tokio::select! {
            biased;
            _ = heartbeats.tick() => writer.send(&DeviceUpdateMessage::Heartbeat).await?,
            changed = status.changed() => {
                changed.map_err(|_| TrayLinkError::StateClosed)?;
                let update = status.borrow_and_update().update.clone();
                // Only the update fields travel here, not the rest of the
                // Device status: a change of the rest sends nothing. Every
                // answer to a Begin is a change, since it counts the Begin
                // (ADR-0009).
                if sent.as_ref() != Some(&update) {
                    writer.send(&DeviceUpdateMessage::Status(update.clone())).await?;
                    sent = Some(update);
                }
            }
        }
    }
}

async fn receive_updates(
    reader: &mut MessageReader<OwnedReadHalf, TrayUpdateMessage>,
    updates: &mut UpdateReceiver,
) -> Result<(), TrayLinkError> {
    let mut silence = Silence::new();
    loop {
        let message = tokio::select! {
            // A message already here wins: what the Tray app sent while the
            // one before was handled (a chunk written, say) is not silence.
            // Both are cancel-safe.
            biased;
            message = reader.recv() => message?,
            () = silence.dead() => return Err(TrayLinkError::Silent),
        };
        silence.heard();
        match message {
            None => return Ok(()),
            Some(TrayUpdateMessage::Update(part)) => updates.on_part(part).await,
            // Its arrival is all that counts.
            Some(TrayUpdateMessage::Heartbeat) => {}
        }
    }
}

/// Sends the Device status (at once, then on every change), the input actions
/// from the Device app, the requests for missing Artwork and the logs the Tray
/// app asked for to the Tray app, in order, and a heartbeat every second
/// ([`protocol::heartbeats`]).
///
/// The logs go out one part per turn of this loop, each a message of at most
/// about 64 KiB, after everything else that is due: a heartbeat, a status, an
/// input action. So however much the Device has kept (8 MiB), the Tray app
/// hears something every few milliseconds and its silence rule works as it
/// does without logs, and a heartbeat falling due meanwhile goes out before the
/// next part. They are collected off this loop (`receive_from_tray` starts
/// that), and reading from the Tray app goes on meanwhile.
async fn send_to_tray(
    writer: &mut MessageWriter<OwnedWriteHalf, DeviceMessage>,
    mut inputs: broadcast::Receiver<InputAction>,
    mut missing_artwork: mpsc::Receiver<ArtworkId>,
    mut logs_ready: mpsc::Receiver<LogStream>,
    mut status: watch::Receiver<DeviceStatus>,
) -> Result<(), TrayLinkError> {
    let mut heartbeats = protocol::heartbeats();
    // Marked changed, so the current status goes out first.
    status.mark_changed();
    // The answer to a request for the logs being sent.
    let mut streaming: Option<LogStream> = None;
    loop {
        let input = tokio::select! {
            // In this order on every poll: the parts of the logs come last,
            // so a heartbeat that falls due never waits for more than the
            // one part being written.
            biased;
            _ = heartbeats.tick() => {
                writer.send(&DeviceMessage::Heartbeat).await?;
                continue;
            }
            changed = status.changed() => {
                // The Device daemon's own state outlives every connection;
                // were it gone, there is nothing left to report.
                changed.map_err(|_| TrayLinkError::StateClosed)?;
                let current = status.borrow_and_update().clone();
                writer.send(&DeviceMessage::Status(current)).await?;
                continue;
            }
            input = inputs.recv() => input,
            // Ends only with `receive_from_tray`, which ends the connection.
            Some(id) = missing_artwork.recv() => {
                writer.send(&DeviceMessage::MissingArtwork(id)).await?;
                continue;
            }
            // Ends only with `receive_from_tray`, which ends the connection.
            Some(stream) = logs_ready.recv(), if streaming.is_none() => {
                tracing::info!("sending the logs to the Tray app");
                streaming = Some(stream);
                continue;
            }
            () = std::future::ready(()), if streaming.is_some() => {
                let Some(stream) = streaming.as_mut() else { continue };
                let part = stream.next_part();
                if part == LogsPart::End {
                    // Done before the end goes out, so a request that follows
                    // it is answered anew.
                    streaming = None;
                }
                writer.send(&DeviceMessage::Logs(part)).await?;
                continue;
            }
        };
        match input {
            Ok(action) => writer.send(&DeviceMessage::Input(action)).await?,
            Err(RecvError::Lagged(dropped)) => {
                tracing::warn!(
                    dropped,
                    "input actions arrived faster than the Tray app took them"
                );
            }
            // Unreachable: `serve` owns a sender and ends every connection it
            // accepted before it drops that sender, so the channel never
            // closes under a running connection.
            Err(RecvError::Closed) => return Ok(()),
        }
    }
}

/// Keeps what the Tray app reports in `state`, until the Tray app closes the
/// connection or falls silent ([`Silence`]). Artwork that Now Playing names
/// and the Device does not keep is asked for through `missing`, once. A request
/// for the logs is answered through `collected`, unless the answer to an
/// earlier request is still on its way (it is the one answer for both).
///
/// An Artwork that breaks the size contract does not get past
/// [`MessageReader::recv`]: the message cannot be read, which ends the
/// connection with the reason logged, before anything is kept.
async fn receive_from_tray(
    reader: &mut MessageReader<OwnedReadHalf, TrayMessage>,
    state: &State,
    missing: mpsc::Sender<ArtworkId>,
    collected: mpsc::Sender<LogStream>,
    answering: Arc<AtomicBool>,
    updates: &mut UpdateReceiver,
) -> Result<(), TrayLinkError> {
    let mut asked_for: Option<ArtworkId> = None;
    // The Artwork the Tray app said it cannot make.
    let mut unavailable: Option<ArtworkId> = None;
    let mut silence = Silence::new();
    loop {
        let message = tokio::select! {
            // A message already here wins: what the Tray app sent while the
            // one before was handled (a chunk written, say) is not silence.
            // Both are cancel-safe.
            biased;
            message = reader.recv() => message?,
            () = silence.dead() => return Err(TrayLinkError::Silent),
        };
        silence.heard();
        let Some(message) = message else { break };
        match message {
            TrayMessage::NowPlaying(current) => {
                let id = current.as_ref().and_then(|now_playing| now_playing.artwork);
                state.now_playing.send_replace(current.map(Arrived::new));
                let Some(id) = id else { continue };
                let kept = state.artworks().get(id);
                match kept {
                    Some(artwork) => state.tell(ArtworkNews::Here(artwork)),
                    None if unavailable == Some(id) => state.tell(ArtworkNews::Unavailable(id)),
                    // Asked for already: it is on its way.
                    None if asked_for == Some(id) => {}
                    None => match missing.try_send(id) {
                        Ok(()) => {
                            tracing::debug!(?id, "asking the Tray app for Artwork");
                            asked_for = Some(id);
                        }
                        Err(TrySendError::Full(_)) => {
                            tracing::debug!(?id, "too many requests for Artwork waiting; dropped");
                        }
                        // `send_to_tray` has ended, which ends this
                        // connection too.
                        Err(TrySendError::Closed(_)) => {}
                    },
                }
            }
            TrayMessage::Artwork(artwork) => {
                tracing::debug!(id = ?artwork.id(), "Artwork from the Tray app");
                state.artworks().insert(artwork.clone());
                if names(state, artwork.id()) {
                    state.tell(ArtworkNews::Here(artwork));
                }
            }
            TrayMessage::ArtworkUnavailable(id) => {
                tracing::debug!(?id, "the Tray app cannot make the Artwork");
                unavailable = Some(id);
                if names(state, id) {
                    state.tell(ArtworkNews::Unavailable(id));
                }
            }
            TrayMessage::Volume(current) => {
                state.volume.send_replace(current);
            }
            TrayMessage::Clock(clock) => {
                state.clock.send_replace(Some(Arrived::new(clock)));
            }
            TrayMessage::Settings(settings) => {
                tracing::debug!(?settings, "settings from the Tray app");
                state.settings.send_replace(Some(settings));
            }
            TrayMessage::RequestLogs => {
                let Some(answering) = Answering::begin(&answering) else {
                    tracing::debug!("the logs are already on their way");
                    continue;
                };
                let logs = state.logs.clone();
                let collected = collected.clone();
                tokio::spawn(async move {
                    let stream = logs.stream(answering).await;
                    // The connection ended meanwhile: the answer goes
                    // nowhere.
                    let _ = collected.send(stream).await;
                });
            }
            // As over the update channel; the outcome shows in the status.
            TrayMessage::Update(part) => updates.on_part(part).await,
            // Its arrival is all that counts.
            TrayMessage::Heartbeat => {}
        }
    }
    Ok(())
}

/// Whether the current Now Playing names the Artwork `id`.
fn names(state: &State, id: ArtworkId) -> bool {
    state
        .now_playing
        .borrow()
        .as_ref()
        .and_then(|arrived| arrived.reported.artwork)
        == Some(id)
}
