//! Sending one package to the Device, the same for App and OS updates: its
//! Begin, its payload in chunks of at most [`MAX_UPDATE_CHUNK`] bytes, then
//! its End, and telling the Device daemon's answer to that Begin from what it
//! showed before (ADR-0009).

use protocol::{MAX_UPDATE_CHUNK, Percent, UpdateChunk, UpdatePart, UpdateStatus};
use std::fmt;
use std::io;

/// Where the payload of a package is read from, a chunk at a time: memory for
/// a Device app, the package file for a TinyThing OS.
pub(crate) trait PayloadSource: fmt::Debug + Send {
    /// How long the payload is.
    fn len(&self) -> u64;

    /// Fills `buffer` with the payload from `offset` on. Called with offsets
    /// that follow each other.
    fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> io::Result<()>;
}

/// Sending one package: its Begin, its payload in chunks of at most
/// [`MAX_UPDATE_CHUNK`] bytes, then its End.
#[derive(Debug)]
pub(crate) struct Transfer {
    begin: UpdatePart,
    payload: Box<dyn PayloadSource>,
    /// The next part: `None` for the Begin, else how much of the payload has
    /// gone out.
    sent: Option<u64>,
    ended: bool,
}

impl Transfer {
    /// Sends `begin` (a `BeginApp` or `BeginOs`), then `payload`.
    pub(crate) fn new(begin: UpdatePart, payload: Box<dyn PayloadSource>) -> Self {
        Self {
            begin,
            payload,
            sent: None,
            ended: false,
        }
    }

    /// The next part to send, `None` after the End. A payload that cannot be
    /// read any further is ended where it stops: the Device daemon then
    /// refuses it as damaged, which the status shows.
    pub(crate) fn next_part(&mut self) -> Option<UpdatePart> {
        let Some(sent) = self.sent else {
            self.sent = Some(0);
            return Some(self.begin.clone());
        };
        let len = self.payload.len();
        if !self.ended && sent < len {
            let size = (len - sent).min(MAX_UPDATE_CHUNK as u64);
            let mut chunk = vec![0; usize::try_from(size).unwrap_or(MAX_UPDATE_CHUNK)];
            match self.payload.read_at(sent, &mut chunk) {
                Ok(()) => {
                    self.sent = Some(sent + size);
                    let chunk = UpdateChunk::new(chunk)
                        .expect("a chunk of at most MAX_UPDATE_CHUNK bytes fits");
                    return Some(UpdatePart::Chunk(chunk));
                }
                Err(error) => {
                    tracing::error!(%error, sent, len, "cannot read the package being sent; ending it here");
                }
            }
        }
        if self.ended {
            return None;
        }
        self.ended = true;
        Some(UpdatePart::End)
    }

    /// How much of the payload has gone out.
    pub(crate) fn percent(&self) -> Percent {
        let total = self.payload.len();
        let sent = self.sent.unwrap_or(0);
        // An empty payload is all sent at once.
        let percent = sent.saturating_mul(100).checked_div(total).unwrap_or(100);
        Percent::new(u8::try_from(percent).unwrap_or(100)).unwrap_or(Percent::MAX)
    }
}

/// One kind of Device update over one connection: sends its package at most
/// once, and tells when the Device daemon has answered the Begin.
#[derive(Debug, Default)]
pub(crate) enum Delivery {
    /// Nothing sent yet.
    #[default]
    NotYet,
    Sending {
        transfer: Transfer,
        /// The `begins` of the status the sending started on: a status that
        /// shows no more Begins handled is from before this Begin
        /// ([`answers_the_begin`]).
        begins_before: u32,
    },
    /// Everything was sent: nothing more over this connection.
    AllSent,
    /// The Device refused the package or is busy otherwise: nothing more
    /// over this connection.
    Refused,
}

impl Delivery {
    /// Starts `transfer`, decided on a status that showed `begins`.
    pub(crate) fn start(&mut self, transfer: Transfer, begins: u32) {
        *self = Self::Sending {
            transfer,
            begins_before: begins,
        };
    }

    pub(crate) fn not_yet(&self) -> bool {
        matches!(self, Self::NotYet)
    }

    /// Whether a part waits to go out ([`next_part`](Self::next_part)).
    pub(crate) fn sending(&self) -> bool {
        matches!(self, Self::Sending { .. })
    }

    /// Whether `status`, while sending, is the Device daemon's answer to (or
    /// later than) the Begin sent: only then can a refusal in it end the
    /// sending.
    pub(crate) fn answered_by(&self, status: &UpdateStatus) -> bool {
        match self {
            Self::Sending { begins_before, .. } => answers_the_begin(status.begins, *begins_before),
            _ => false,
        }
    }

    /// The Device refused the package or is busy otherwise: sends no more.
    pub(crate) fn refused(&mut self) {
        *self = Self::Refused;
    }

    /// The next part to send, while [`sending`](Self::sending); `None`
    /// otherwise. After the End, everything is sent.
    pub(crate) fn next_part(&mut self) -> Option<UpdatePart> {
        let Self::Sending { transfer, .. } = self else {
            return None;
        };
        let part = transfer.next_part();
        if part.is_none() || part == Some(UpdatePart::End) {
            *self = Self::AllSent;
        }
        part
    }

    /// How much of the payload has gone out, while sending.
    pub(crate) fn percent(&self) -> Option<Percent> {
        match self {
            Self::Sending { transfer, .. } => Some(transfer.percent()),
            _ => None,
        }
    }

    /// What this connection has sent of the package.
    pub(crate) fn sent(&self) -> Sent {
        match self {
            Self::NotYet => Sent::No,
            Self::Sending { .. } | Self::AllSent => Sent::Yes,
            Self::Refused => Sent::EndedByRefusal,
        }
    }
}

/// What a connection has sent of a package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sent {
    /// Nothing.
    No,
    /// All of it, or the Begin and some of it.
    Yes,
    /// Some of it, until the Device refused it or turned out busy.
    EndedByRefusal,
}

impl Sent {
    pub(crate) fn any(self) -> bool {
        self != Self::No
    }
}

/// Whether a status with `begins` Begins handled is the Device daemon's
/// answer to (or later than) a Begin sent on a status with `before`: only
/// then does a refusal in it refer to that Begin and not to an earlier one
/// that the Device daemon repeats. The counter wraps.
fn answers_the_begin(begins: u32, before: u32) -> bool {
    let after = begins.wrapping_sub(before);
    (1..=u32::MAX / 2).contains(&after)
}
