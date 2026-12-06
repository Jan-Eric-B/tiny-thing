//! The update channel from the Tray app's side: after a protocol version
//! mismatch the connection carries only Device updates (ADR-0009). The Tray
//! core keeps it like a session (heartbeats every second, 3 seconds of
//! silence end it) and sends the bundled Device app when the Device's status
//! calls for it, as in a session.

use crate::SessionError;
use crate::app_update::{AppUpdates, UpdateRun};
use protocol::{
    DeviceUpdateMessage, MessageReader, MessageWriter, MismatchedPeer, Silence, TrayUpdateMessage,
    UpdateStatus,
};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::watch;

/// A connection to a Device daemon at another protocol version, over the
/// update channel.
#[derive(Debug)]
pub(crate) struct UpdateChannel {
    peer: MismatchedPeer,
    reader: MessageReader<OwnedReadHalf, DeviceUpdateMessage>,
    writer: MessageWriter<OwnedWriteHalf, TrayUpdateMessage>,
}

impl UpdateChannel {
    pub(crate) fn new(
        peer: MismatchedPeer,
        reader: MessageReader<OwnedReadHalf, DeviceUpdateMessage>,
        writer: MessageWriter<OwnedWriteHalf, TrayUpdateMessage>,
    ) -> Self {
        Self {
            peer,
            reader,
            writer,
        }
    }

    /// What the Device daemon's Handshake said.
    pub(crate) fn peer(&self) -> MismatchedPeer {
        self.peer
    }

    /// Keeps the channel and takes part in `app_updates` until the connection
    /// is lost ([`SessionError::DeviceGone`]) or the Device daemon has been
    /// silent for 3 seconds ([`SessionError::Silent`]).
    pub(crate) async fn run(self, app_updates: &AppUpdates) -> SessionError {
        let Self {
            mut reader,
            mut writer,
            ..
        } = self;
        let (statuses, status) = watch::channel(None);
        let result = tokio::select! {
            // Reading first, so a status that arrived is taken before the
            // next chunk goes out.
            biased;
            result = receive(&mut reader, &statuses) => result,
            result = send(&mut writer, status, app_updates.run()) => result,
        };
        match result {
            Ok(never) => match never {},
            Err(error) => error,
        }
    }
}

/// Reads the Device daemon's messages, passing each status on to `statuses`,
/// until the connection is lost or silent.
async fn receive(
    reader: &mut MessageReader<OwnedReadHalf, DeviceUpdateMessage>,
    statuses: &watch::Sender<Option<UpdateStatus>>,
) -> Result<std::convert::Infallible, SessionError> {
    let mut silence = Silence::new();
    loop {
        let message = tokio::select! {
            // Both are cancel-safe.
            message = reader.recv() => message?,
            () = silence.dead() => return Err(SessionError::Silent),
        };
        silence.heard();
        match message {
            None => return Err(SessionError::DeviceGone),
            // Its arrival is all that counts.
            Some(DeviceUpdateMessage::Heartbeat) => {}
            Some(DeviceUpdateMessage::Status(status)) => {
                statuses.send_replace(Some(status));
            }
        }
    }
}

/// Sends a heartbeat every second and the parts of the App update, these
/// last, so a heartbeat that falls due never waits for more than the one
/// chunk being written.
async fn send(
    writer: &mut MessageWriter<OwnedWriteHalf, TrayUpdateMessage>,
    mut status: watch::Receiver<Option<UpdateStatus>>,
    mut app_update: UpdateRun,
) -> Result<std::convert::Infallible, SessionError> {
    let mut heartbeats = protocol::heartbeats();
    loop {
        tokio::select! {
            biased;
            _ = heartbeats.tick() => writer.send(&TrayUpdateMessage::Heartbeat).await?,
            // The sender lives as long as the channel.
            Ok(()) = status.changed() => {
                if let Some(status) = status.borrow_and_update().as_ref() {
                    app_update.status(status);
                }
            }
            () = std::future::ready(()), if app_update.sending() => {
                let Some(part) = app_update.next_part() else { continue };
                writer.send(&TrayUpdateMessage::Update(part)).await?;
                // Lets the reading run between the chunks, also when writing
                // never has to wait.
                tokio::task::yield_now().await;
            }
        }
    }
}
