use crate::frame::{self, FrameError, MessageReader, MessageWriter};
use crate::update_channel::{
    FIRST_WITH_UPDATE_CHANNEL, UPDATE_CHANNEL_VERSION, UpdateChannelVersion,
};
use crate::version::{PROTOCOL_VERSION, ProtocolVersion, SoftwareVersion};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};

/// How long the whole Handshake may take before a side gives up on it.
///
/// Over the USB network both Handshakes need milliseconds, so this only bites
/// when the peer is gone or not a TinyThing program at all. Without it, a
/// half-open connection (USB unplugged, computer asleep) would hang the
/// Handshake until TCP gives up, which can take hours.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// The first message of a connection between the Tray app and the Device
/// daemon, sent by both sides.
///
/// Its three fields are a frozen prefix (ADR-0009): every later protocol
/// version starts its Handshake with them, in this order and encoding, and
/// may only append fields after them. A peer at another protocol version
/// reads just the prefix, so both sides can still fall into the update
/// channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handshake {
    /// Must stay the first field in every protocol version: a peer decodes it
    /// before anything else, so that a mismatch is still recognised when the
    /// rest of the Handshake has changed shape.
    pub protocol_version: ProtocolVersion,
    /// The update channel version the sender speaks.
    pub update_channel: UpdateChannelVersion,
    /// The TinyThing version of the sending program.
    pub software_version: SoftwareVersion,
}

/// A peer at another protocol version that has the update channel too: what
/// its Handshake's frozen prefix says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MismatchedPeer {
    /// The protocol version of the peer, not this side's.
    pub protocol_version: ProtocolVersion,
    /// The TinyThing version of the peer.
    pub software_version: SoftwareVersion,
    /// The update channel version both sides speak: the lower of the two.
    pub update_channel: UpdateChannelVersion,
}

/// The frozen prefix of every Handshake from [`FIRST_WITH_UPDATE_CHANNEL`] on;
/// what follows it is ignored.
#[derive(Deserialize)]
struct FrozenPrefix {
    protocol_version: ProtocolVersion,
    update_channel: UpdateChannelVersion,
    software_version: SoftwareVersion,
}

/// What a completed Handshake leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exchanged {
    /// Both sides speak the same protocol version: a session starts. Holds
    /// the peer's Handshake.
    Session(Handshake),
    /// The protocol versions differ, and both sides have the update channel:
    /// both go on over the same connection with its messages only
    /// ([`TrayUpdateMessage`](crate::TrayUpdateMessage) and
    /// [`DeviceUpdateMessage`](crate::DeviceUpdateMessage); change the
    /// reader's and writer's type with `retype`). The peer decides the same
    /// from the same two Handshakes. The Device daemon always serves the
    /// update channel; the Tray app decides whether to send an update.
    UpdateChannel(MismatchedPeer),
}

/// Why the Handshake did not complete.
#[derive(Debug, thiserror::Error)]
pub enum HandshakeError {
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error("the peer closed the connection before sending its Handshake")]
    Closed,
    #[error("the peer did not complete the Handshake within {HANDSHAKE_TIMEOUT:?}")]
    TimedOut,
    /// The two sides speak different protocol versions, and at least one has
    /// no update channel (a peer from before it, or at update channel version
    /// 0): nothing can go on over this connection.
    #[error("protocol version mismatch: this side speaks {ours}, the peer speaks {theirs}")]
    ProtocolMismatch {
        ours: ProtocolVersion,
        theirs: ProtocolVersion,
    },
}

impl Handshake {
    /// The Handshake of a program at `software_version` speaking this build's
    /// protocol version.
    pub const fn current(software_version: SoftwareVersion) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            update_channel: UPDATE_CHANNEL_VERSION,
            software_version,
        }
    }

    /// Sends this Handshake, then receives the peer's, as the first frame on
    /// the reader and writer that carry the connection's messages afterwards.
    ///
    /// Leads to a session or, after a protocol version mismatch, to the update
    /// channel ([`Exchanged`]). The own Handshake always goes out first, so the
    /// peer learns this side's versions even when this side then reports
    /// [`HandshakeError::ProtocolMismatch`]. Gives up with
    /// [`HandshakeError::TimedOut`] after [`HANDSHAKE_TIMEOUT`].
    pub async fn exchange<R, W, In, Out>(
        &self,
        reader: &mut MessageReader<R, In>,
        writer: &mut MessageWriter<W, Out>,
    ) -> Result<Exchanged, HandshakeError>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        tokio::time::timeout(HANDSHAKE_TIMEOUT, self.exchange_untimed(reader, writer))
            .await
            .map_err(|_| HandshakeError::TimedOut)?
    }

    async fn exchange_untimed<R, W, In, Out>(
        &self,
        reader: &mut MessageReader<R, In>,
        writer: &mut MessageWriter<W, Out>,
    ) -> Result<Exchanged, HandshakeError>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        writer.send_frame(self).await?;
        frame::log_message("sent", self);
        let payload = reader.recv_frame().await?.ok_or(HandshakeError::Closed)?;

        let (theirs, _) =
            postcard::take_from_bytes::<ProtocolVersion>(&payload).map_err(FrameError::Decode)?;
        if theirs == self.protocol_version {
            let handshake: Handshake = frame::decode(&payload)?;
            frame::log_message("received", &handshake);
            return Ok(Exchanged::Session(handshake));
        }
        // A prefix that does not read counts as no update channel.
        let prefix = (theirs >= FIRST_WITH_UPDATE_CHANNEL)
            .then(|| postcard::take_from_bytes::<FrozenPrefix>(&payload).ok())
            .flatten()
            .map(|(prefix, _)| prefix);
        let peer = prefix.and_then(|prefix| {
            let update_channel = prefix.update_channel.min(self.update_channel);
            (update_channel >= UpdateChannelVersion(1)).then_some(MismatchedPeer {
                protocol_version: prefix.protocol_version,
                software_version: prefix.software_version,
                update_channel,
            })
        });
        match peer {
            Some(peer) => {
                frame::log_message("received the update channel's Handshake", &peer);
                Ok(Exchanged::UpdateChannel(peer))
            }
            None => Err(HandshakeError::ProtocolMismatch {
                ours: self.protocol_version,
                theirs,
            }),
        }
    }
}
