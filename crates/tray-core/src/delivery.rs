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

    /// Fills `buffer` with the payload from `offset` on.
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<()>;
}

/// The parts of one package, in order: its Begin, its payload in chunks of
/// at most [`MAX_UPDATE_CHUNK`] bytes, then its End.
#[derive(Debug)]
pub(crate) struct Transfer {
    begin: UpdatePart,
    payload: Box<dyn PayloadSource>,
    /// The next part: `None` for the Begin, else how much of the payload has
    /// gone out.
    sent: Option<u64>,
}

/// What goes out next of a package.
#[derive(Debug)]
pub(crate) enum Next {
    /// A part, with more to follow.
    Part(UpdatePart),
    /// The last part: the End.
    Ended(UpdatePart),
    /// The payload cannot be read: nothing more goes out. An End now would
    /// only have the Device daemon check a package cut short.
    Unreadable(io::Error),
}

impl Transfer {
    /// Sends `begin` (a `BeginApp` or `BeginOs`), then `payload`.
    pub(crate) fn new(begin: UpdatePart, payload: Box<dyn PayloadSource>) -> Self {
        Self {
            begin,
            payload,
            sent: None,
        }
    }

    /// The next part: the End once the whole payload went out, and again
    /// when asked after it.
    fn next_part(&mut self) -> Next {
        let Some(sent) = self.sent else {
            self.sent = Some(0);
            return Next::Part(self.begin.clone());
        };
        let len = self.payload.len();
        if sent >= len {
            return Next::Ended(UpdatePart::End);
        }
        let size = (len - sent).min(MAX_UPDATE_CHUNK as u64);
        let mut chunk = vec![0; usize::try_from(size).unwrap_or(MAX_UPDATE_CHUNK)];
        if let Err(error) = self.payload.read_at(sent, &mut chunk) {
            return Next::Unreadable(error);
        }
        self.sent = Some(sent + size);
        let chunk =
            UpdateChunk::new(chunk).expect("a chunk of at most MAX_UPDATE_CHUNK bytes fits");
        Next::Part(UpdatePart::Chunk(chunk))
    }

    /// How much of the payload has gone out.
    fn percent(&self) -> Percent {
        let total = self.payload.len();
        let sent = self.sent.unwrap_or(0);
        // An empty payload is all sent at once.
        let percent = sent.saturating_mul(100).checked_div(total).unwrap_or(100);
        Percent::new(u8::try_from(percent).unwrap_or(100)).unwrap_or(Percent::MAX)
    }
}

/// One package going to the Device over one connection: its parts, and
/// whether the Device daemon has answered its Begin. The Device may still
/// take the package in until both the End is out and a status has answered
/// the Begin ([`over`](Self::over)).
#[derive(Debug)]
pub(crate) struct Delivery {
    transfer: Transfer,
    /// The `begins` of the status the sending started on: a status that
    /// shows no more Begins handled is from before this Begin
    /// ([`answers_the_begin`]).
    begins_before: u32,
    answered: bool,
    /// The End went out, or nothing more can.
    ended: bool,
}

impl Delivery {
    /// Sends `transfer`, decided on a status that showed `begins`.
    pub(crate) fn new(transfer: Transfer, begins: u32) -> Self {
        Self {
            transfer,
            begins_before: begins,
            answered: false,
            ended: false,
        }
    }

    /// Whether a part waits to go out ([`next_part`](Self::next_part)).
    pub(crate) fn sending(&self) -> bool {
        !self.ended
    }

    /// The next part, while [`sending`](Self::sending).
    pub(crate) fn next_part(&mut self) -> Next {
        let next = self.transfer.next_part();
        if matches!(next, Next::Ended(_) | Next::Unreadable(_)) {
            self.ended = true;
        }
        next
    }

    /// Whether `status` is the Device daemon's answer to the Begin sent (or
    /// later than it): only then can it end the sending. Notes the answer.
    pub(crate) fn answered_by(&mut self, status: &UpdateStatus) -> bool {
        if answers_the_begin(status.begins, self.begins_before) {
            self.answered = true;
        }
        self.answered
    }

    /// Whether the Device has all it will get of the package and has
    /// answered its Begin: nothing of it is on its way any more.
    pub(crate) fn over(&self) -> bool {
        self.ended && self.answered
    }

    /// How much of the payload has gone out.
    pub(crate) fn percent(&self) -> Percent {
        self.transfer.percent()
    }
}

/// What a connection has sent of a package.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Sent {
    /// Nothing (or only a Begin the Device was too busy for).
    #[default]
    No,
    /// All of it, or as much as it could.
    Yes,
    /// Some of it, until the Device refused it.
    EndedByRefusal,
}

impl Sent {
    pub(crate) fn any(self) -> bool {
        self != Self::No
    }
}

/// How a status that answers a Begin bears on the package being sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    /// The sending goes on (or is over).
    GoesOn,
    /// The Device refused the package: nothing more of it over this
    /// connection.
    Refused,
    /// The Device was busy with another Device update: the package may go
    /// again later.
    Busy,
}

/// Whether a status with `begins` Begins handled is the Device daemon's
/// answer to (or later than) a Begin sent on a status with `before`: only
/// then does a refusal in it refer to that Begin and not to an earlier one
/// that the Device daemon repeats. The counter wraps.
fn answers_the_begin(begins: u32, before: u32) -> bool {
    let after = begins.wrapping_sub(before);
    (1..=u32::MAX / 2).contains(&after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::PackageHead;

    #[derive(Debug)]
    struct Bytes(Vec<u8>);

    impl PayloadSource for Bytes {
        fn len(&self) -> u64 {
            self.0.len() as u64
        }

        fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<()> {
            let start = usize::try_from(offset).unwrap_or(usize::MAX);
            let bytes = self
                .0
                .get(start..start + buffer.len())
                .ok_or(io::ErrorKind::UnexpectedEof)?;
            buffer.copy_from_slice(bytes);
            Ok(())
        }
    }

    /// Reads like `Bytes` up to `fails_at`, and fails from there on.
    #[derive(Debug)]
    struct BreaksAt {
        bytes: Bytes,
        fails_at: u64,
    }

    impl PayloadSource for BreaksAt {
        fn len(&self) -> u64 {
            self.bytes.len()
        }

        fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<()> {
            if offset + buffer.len() as u64 > self.fails_at {
                return Err(io::Error::other("the disk is gone"));
            }
            self.bytes.read_at(offset, buffer)
        }
    }

    fn begin() -> UpdatePart {
        UpdatePart::BeginApp(PackageHead::new(vec![1, 2, 3]).unwrap())
    }

    fn payload(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    fn delivery(payload: impl PayloadSource + 'static) -> Delivery {
        Delivery::new(Transfer::new(begin(), Box::new(payload)), 0)
    }

    /// Every part `delivery` sends, the End or the read error included.
    fn all_parts(delivery: &mut Delivery) -> Vec<Next> {
        let mut parts = Vec::new();
        while delivery.sending() {
            parts.push(delivery.next_part());
        }
        parts
    }

    #[test]
    fn a_package_goes_out_as_begin_chunks_and_end() {
        let bytes = payload(150 * 1024);
        let mut delivery = delivery(Bytes(bytes.clone()));

        let parts = all_parts(&mut delivery);

        assert!(matches!(&parts[0], Next::Part(part) if *part == begin()));
        assert!(matches!(parts.last(), Some(Next::Ended(UpdatePart::End))));
        let chunks: Vec<&[u8]> = parts[1..parts.len() - 1]
            .iter()
            .map(|part| match part {
                Next::Part(UpdatePart::Chunk(chunk)) => chunk.as_bytes(),
                other => panic!("expected a chunk, got {other:?}"),
            })
            .collect();
        assert_eq!(
            chunks.iter().map(|chunk| chunk.len()).collect::<Vec<_>>(),
            [64 * 1024, 64 * 1024, 22 * 1024]
        );
        assert_eq!(chunks.concat(), bytes);
    }

    #[test]
    fn an_empty_payload_goes_out_as_begin_and_end() {
        let mut delivery = delivery(Bytes(Vec::new()));
        let parts = all_parts(&mut delivery);
        assert_eq!(parts.len(), 2);
        assert!(matches!(parts[1], Next::Ended(UpdatePart::End)));
        assert_eq!(delivery.percent(), Percent::MAX);
    }

    #[test]
    fn the_percentage_follows_the_payload_sent() {
        let mut delivery = delivery(Bytes(payload(200)));
        assert_eq!(delivery.percent(), Percent::MIN);
        delivery.next_part();
        assert_eq!(delivery.percent(), Percent::MIN, "after the Begin");
        all_parts(&mut delivery);
        assert_eq!(delivery.percent(), Percent::MAX);
    }

    #[test]
    fn a_payload_that_cannot_be_read_ends_without_an_end() {
        let mut delivery = delivery(BreaksAt {
            bytes: Bytes(payload(150 * 1024)),
            fails_at: 100 * 1024,
        });

        let parts = all_parts(&mut delivery);

        assert_eq!(parts.len(), 3, "the Begin, one chunk, then the error");
        assert!(matches!(parts[1], Next::Part(UpdatePart::Chunk(_))));
        assert!(matches!(parts[2], Next::Unreadable(_)));
        assert!(!delivery.sending());
    }

    fn status_with(begins: u32) -> UpdateStatus {
        UpdateStatus {
            begins,
            ..UpdateStatus::default()
        }
    }

    #[test]
    fn only_a_status_with_more_begins_answers_the_begin_and_it_stays_answered() {
        let mut delivery = Delivery::new(Transfer::new(begin(), Box::new(Bytes(payload(10)))), 4);
        assert!(
            !delivery.answered_by(&status_with(4)),
            "no Begin handled since"
        );
        assert!(!delivery.answered_by(&status_with(3)), "from before");
        assert!(delivery.answered_by(&status_with(5)));
        assert!(
            delivery.answered_by(&status_with(4)),
            "answered stays answered"
        );
    }

    #[test]
    fn it_is_over_once_the_end_is_out_and_the_begin_answered() {
        let mut ended_first = delivery(Bytes(payload(10)));
        all_parts(&mut ended_first);
        assert!(!ended_first.over(), "the End is out, unanswered");
        ended_first.answered_by(&status_with(1));
        assert!(ended_first.over());

        let mut answered_first = delivery(Bytes(payload(10)));
        answered_first.next_part();
        answered_first.answered_by(&status_with(1));
        assert!(!answered_first.over(), "answered, the End not out");
        all_parts(&mut answered_first);
        assert!(answered_first.over());
    }

    #[test]
    fn the_begins_count_answers_across_its_wrap() {
        assert!(answers_the_begin(1, 0));
        assert!(answers_the_begin(0, u32::MAX), "wrapped to 0");
        assert!(answers_the_begin(2, u32::MAX - 1), "wrapped past 0");
        assert!(!answers_the_begin(u32::MAX, 0), "from before the Begin");
        assert!(!answers_the_begin(7, 7), "no Begin handled since");
        assert!(answers_the_begin(u32::MAX / 2, 0), "the farthest ahead");
        assert!(!answers_the_begin(u32::MAX / 2 + 1, 0), "too far ahead");
    }
}
