//! A stand-in Device daemon for the Tray core's Device update tests: it
//! reports a scripted status and records the parts it receives. Included by
//! the test files that use it (`#[path]`), not by `support`.

#![allow(
    dead_code,
    reason = "each test file that includes this module uses only some of it"
)]

use protocol::{
    DeviceMessage, DeviceStatus, DeviceUpdateMessage, Handshake, MessageReader, MessageWriter,
    PROTOCOL_VERSION, ProtocolVersion, SoftwareVersion, TrayMessage, TrayUpdateMessage,
    UPDATE_CHANNEL_VERSION, UpdatePart, UpdateStatus,
};
use std::net::SocketAddr;
use std::time::Duration;
use test_support::PATIENCE;
use tokio::net::TcpListener;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{mpsc, watch};

/// How long to watch for something that must not happen.
pub const QUIET: Duration = Duration::from_millis(300);

/// How the stand-in Device daemon answers the Handshake.
#[derive(Clone, Copy)]
pub enum Speaks {
    /// This protocol version: a session.
    Same,
    /// Another protocol version with the update channel.
    Other,
}

/// What the stand-in Device daemon received, per connection.
#[derive(Debug)]
pub enum Received {
    Connected,
    Part(UpdatePart),
}

/// A stand-in Device daemon: answers every connection's Handshake as
/// `speaks`, reports `status` at once and on every change, sends a heartbeat
/// every second, and records the update parts it receives.
pub struct StandIn {
    pub address: SocketAddr,
    status: watch::Sender<UpdateStatus>,
    pub received: mpsc::UnboundedReceiver<Received>,
    /// Closing it ends the connection that runs.
    drop_connection: watch::Sender<u32>,
}

pub async fn stand_in(speaks: Speaks, status: UpdateStatus) -> StandIn {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let (status, status_rx) = watch::channel(status);
    let (record, received) = mpsc::unbounded_channel();
    let (drop_connection, dropped) = watch::channel(0_u32);
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, write) = stream.into_split();
            let mut status = status_rx.clone();
            let record = record.clone();
            let mut dropped = dropped.clone();
            dropped.borrow_and_update();
            tokio::spawn(async move {
                tokio::select! {
                    () = serve(speaks, read, write, &mut status, &record) => {}
                    _ = dropped.changed() => {}
                }
            });
        }
    });
    StandIn {
        address,
        status,
        received,
        drop_connection,
    }
}

async fn serve(
    speaks: Speaks,
    read: OwnedReadHalf,
    write: OwnedWriteHalf,
    status: &mut watch::Receiver<UpdateStatus>,
    record: &mpsc::UnboundedSender<Received>,
) {
    let mut reader = MessageReader::<_, TrayMessage>::new(read);
    let mut writer = MessageWriter::<_, DeviceMessage>::new(write);
    let handshake = match speaks {
        Speaks::Same => Handshake::current(SoftwareVersion::new(0, 1, 0)),
        Speaks::Other => Handshake {
            protocol_version: ProtocolVersion(PROTOCOL_VERSION.0 + 1),
            update_channel: UPDATE_CHANNEL_VERSION,
            software_version: SoftwareVersion::new(9, 0, 0),
        },
    };
    handshake.exchange(&mut reader, &mut writer).await.unwrap();
    record.send(Received::Connected).unwrap();
    status.mark_changed();
    match speaks {
        Speaks::Same => {
            let parts = |message| match message {
                TrayMessage::Update(part) => Some(part),
                _ => None,
            };
            let status_message = |update| {
                DeviceMessage::Status(DeviceStatus {
                    app_version: None,
                    update,
                })
            };
            talk(
                reader,
                writer,
                status,
                record,
                parts,
                status_message,
                DeviceMessage::Heartbeat,
            )
            .await;
        }
        Speaks::Other => {
            let parts = |message| match message {
                TrayUpdateMessage::Update(part) => Some(part),
                TrayUpdateMessage::Heartbeat => None,
            };
            talk(
                reader.retype(),
                writer.retype(),
                status,
                record,
                parts,
                DeviceUpdateMessage::Status,
                DeviceUpdateMessage::Heartbeat,
            )
            .await;
        }
    }
}

async fn talk<In, Out>(
    mut reader: MessageReader<OwnedReadHalf, In>,
    mut writer: MessageWriter<OwnedWriteHalf, Out>,
    status: &mut watch::Receiver<UpdateStatus>,
    record: &mpsc::UnboundedSender<Received>,
    parts: impl Fn(In) -> Option<UpdatePart>,
    status_message: impl Fn(UpdateStatus) -> Out,
    heartbeat: Out,
) where
    In: serde::de::DeserializeOwned + std::fmt::Debug,
    Out: serde::Serialize + std::fmt::Debug,
{
    let mut heartbeats = protocol::heartbeats();
    loop {
        tokio::select! {
            message = reader.recv() => {
                let Ok(Some(message)) = message else { return };
                if let Some(part) = parts(message) {
                    let _ = record.send(Received::Part(part));
                }
            }
            Ok(()) = status.changed() => {
                let current = status.borrow_and_update().clone();
                if writer.send(&status_message(current)).await.is_err() {
                    return;
                }
            }
            _ = heartbeats.tick() => {
                if writer.send(&heartbeat).await.is_err() {
                    return;
                }
            }
        }
    }
}

impl StandIn {
    /// Waits for the next thing received, failing the test after [`PATIENCE`].
    pub async fn next(&mut self) -> Received {
        tokio::time::timeout(PATIENCE, self.received.recv())
            .await
            .expect("nothing received")
            .unwrap()
    }

    /// Waits for the next connection.
    pub async fn connected(&mut self) {
        let received = self.next().await;
        assert!(matches!(received, Received::Connected), "{received:?}");
    }

    /// Takes one whole App update, Begin to End, and returns its payload.
    pub async fn one_update(&mut self) -> Vec<u8> {
        let (begin, payload) = self.one_transfer().await;
        assert!(matches!(begin, UpdatePart::BeginApp(_)), "{begin:?}");
        payload
    }

    /// Takes one whole transfer, Begin to End, and returns its Begin and its
    /// payload.
    pub async fn one_transfer(&mut self) -> (UpdatePart, Vec<u8>) {
        let begin = match self.next().await {
            Received::Part(begin @ (UpdatePart::BeginApp(_) | UpdatePart::BeginOs(_))) => begin,
            other => panic!("expected a Begin, got {other:?}"),
        };
        let mut payload = Vec::new();
        loop {
            match self.next().await {
                Received::Part(UpdatePart::Chunk(chunk)) => payload.extend(chunk.as_bytes()),
                Received::Part(UpdatePart::End) => return (begin, payload),
                other => panic!("expected a chunk or the End, got {other:?}"),
            }
        }
    }

    /// Fails the test if anything arrives within [`QUIET`].
    pub async fn nothing_more(&mut self) {
        if let Ok(received) = tokio::time::timeout(QUIET, self.received.recv()).await {
            panic!("received {received:?}");
        }
    }

    pub fn report(&self, status: UpdateStatus) {
        self.status.send_replace(status);
    }

    pub fn drop_connection(&self) {
        self.drop_connection.send_modify(|count| *count += 1);
    }
}
