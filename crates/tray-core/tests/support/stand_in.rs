//! A stand-in Device daemon for the Tray core's Device update tests: it
//! reports a scripted status and records the parts it receives. Included by
//! the test files that use it (`#[path]`), not by `support`.

#![allow(
    dead_code,
    reason = "each test file that includes this module uses only some of it"
)]

use protocol::{
    AppUpdateState, DeviceMessage, DeviceStatus, DeviceUpdateMessage, Handshake, MessageReader,
    MessageWriter, OsUpdateState, PROTOCOL_VERSION, ProtocolVersion, SoftwareVersion, TrayMessage,
    TrayUpdateMessage, UPDATE_CHANNEL_VERSION, UpdatePart, UpdateStatus,
};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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
/// every second, and records the update parts it receives. Once told to
/// ([`answer_begins`](StandIn::answer_begins)), it answers every Begin as a
/// Device daemon that accepts it does: one Begin more handled, and that kind
/// of package arriving.
pub struct StandIn {
    pub address: SocketAddr,
    status: Arc<watch::Sender<UpdateStatus>>,
    answers_begins: Arc<AtomicBool>,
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
    let status = Arc::new(status);
    let answers_begins = Arc::new(AtomicBool::new(false));
    let (record, received) = mpsc::unbounded_channel();
    let (drop_connection, dropped) = watch::channel(0_u32);
    let intake = Intake {
        record,
        status: Arc::clone(&status),
        answers_begins: Arc::clone(&answers_begins),
    };
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, write) = stream.into_split();
            let mut status = status_rx.clone();
            let intake = intake.clone();
            let mut dropped = dropped.clone();
            dropped.borrow_and_update();
            tokio::spawn(async move {
                tokio::select! {
                    () = serve(speaks, read, write, &mut status, &intake) => {}
                    _ = dropped.changed() => {}
                }
            });
        }
    });
    StandIn {
        address,
        status,
        answers_begins,
        received,
        drop_connection,
    }
}

/// Takes in the update parts: answers a Begin when told to, and records
/// every part.
#[derive(Clone)]
struct Intake {
    record: mpsc::UnboundedSender<Received>,
    status: Arc<watch::Sender<UpdateStatus>>,
    answers_begins: Arc<AtomicBool>,
}

impl Intake {
    fn take(&self, part: UpdatePart) {
        self.answer(&part);
        let _ = self.record.send(Received::Part(part));
    }

    fn answer(&self, part: &UpdatePart) {
        if !self.answers_begins.load(Ordering::SeqCst) {
            return;
        }
        let app = match part {
            UpdatePart::BeginApp(_) => true,
            UpdatePart::BeginOs(_) => false,
            UpdatePart::Chunk(_) | UpdatePart::End => return,
        };
        self.status.send_modify(|status| {
            status.begins = status.begins.wrapping_add(1);
            if app {
                status.app_update = AppUpdateState::Receiving;
            } else {
                status.os_update = OsUpdateState::Receiving;
            }
        });
    }
}

async fn serve(
    speaks: Speaks,
    read: OwnedReadHalf,
    write: OwnedWriteHalf,
    status: &mut watch::Receiver<UpdateStatus>,
    intake: &Intake,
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
    intake.record.send(Received::Connected).unwrap();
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
                intake,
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
                intake,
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
    intake: &Intake,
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
                    intake.take(part);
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
        let first = self.next().await;
        self.transfer_from(first).await
    }

    /// Takes the rest of the transfer that `first` begins, to its End, and
    /// returns its Begin and its payload.
    pub async fn transfer_from(&mut self, first: Received) -> (UpdatePart, Vec<u8>) {
        let begin = match first {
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

    /// From now on, answers every Begin as a Device daemon that accepts it
    /// does: one Begin more handled, and that kind of package arriving.
    pub fn answer_begins(&self) {
        self.answers_begins.store(true, Ordering::SeqCst);
    }

    pub fn drop_connection(&self) {
        self.drop_connection.send_modify(|count| *count += 1);
    }
}
