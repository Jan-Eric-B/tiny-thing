//! Asking the Device for its logs, for Save diagnostics.
//!
//! The session that runs owns the connection, so a request goes through it: a
//! [`LogRequester`] hands the request to the running session
//! ([`SessionLogs`]), which tells the Device and passes the answer back. The
//! Device answers in parts ([`LogsPart`]) that the session puts together
//! ([`AwaitingLogs`]) while its heartbeats and everything else go on as usual.

use protocol::{DeviceLogs, LogsAssembler, LogsPart};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// How long to wait for the Device's logs, from asking to the last part,
/// before giving up. The Device sends up to 8 MiB, which takes a second or two
/// over the USB network; a Device that has not finished by now is not going to.
/// (A limit on the time between parts would be kinder to a slow link, but the
/// parts of a working link arrive within milliseconds of each other, and this
/// one needs no timer of its own in the session.)
pub const LOGS_TIMEOUT: Duration = Duration::from_secs(5);

/// How many requests for the logs may wait to go out to the Device.
const REQUEST_QUEUE: usize = 4;

/// Why the Device's logs could not be had.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LogsUnavailable {
    /// No session with the Device runs (No link or Link), or it ended while
    /// the Tray app waited.
    #[error("the Device is not connected")]
    NotConnected,
    /// The session runs but the Device did not answer in time.
    #[error("the Device did not answer within {LOGS_TIMEOUT:?}")]
    NoAnswer,
    /// The Device answered with more than the Tray app takes in, or in a way
    /// it does not understand.
    #[error("the Device's answer was not what the Tray app expects")]
    Rejected,
}

type Reply = oneshot::Sender<Result<DeviceLogs, LogsUnavailable>>;

/// Asks the Device for its logs. Clones share the connection they came from
/// ([`Connection::log_requester`](crate::Connection::log_requester)).
#[derive(Debug, Clone)]
pub struct LogRequester {
    slot: LogSlot,
}

impl LogRequester {
    pub(crate) fn new(slot: LogSlot) -> Self {
        Self { slot }
    }

    /// The Device's logs, asked for over the session that runs now.
    /// Gives up with [`LogsUnavailable::NotConnected`] when none runs (or it
    /// ends meanwhile), and with [`LogsUnavailable::NoAnswer`] when the whole
    /// answer is not here after [`LOGS_TIMEOUT`].
    pub async fn request(&self) -> Result<DeviceLogs, LogsUnavailable> {
        let session = self.slot.current().ok_or(LogsUnavailable::NotConnected)?;
        tokio::time::timeout(LOGS_TIMEOUT, session.request())
            .await
            .map_err(|_| LogsUnavailable::NoAnswer)?
    }
}

/// Where the running session offers itself to [`LogRequester`]s.
#[derive(Debug, Clone, Default)]
pub(crate) struct LogSlot {
    session: Arc<Mutex<Option<SessionLogs>>>,
}

impl LogSlot {
    /// Requests go to `session` until the returned guard is dropped.
    pub(crate) fn offer(&self, session: SessionLogs) -> Offered<'_> {
        *self.lock() = Some(session);
        Offered { slot: self }
    }

    fn current(&self) -> Option<SessionLogs> {
        self.lock().clone()
    }

    fn lock(&self) -> MutexGuard<'_, Option<SessionLogs>> {
        // An `Option` of a handle is consistent even if a holder panicked.
        self.session.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Withdraws the session from its [`LogSlot`] when dropped.
#[derive(Debug)]
pub(crate) struct Offered<'a> {
    slot: &'a LogSlot,
}

impl Drop for Offered<'_> {
    fn drop(&mut self) {
        *self.slot.lock() = None;
    }
}

/// A handle for asking the Device of one session for its logs.
#[derive(Debug, Clone)]
pub(crate) struct SessionLogs {
    requests: mpsc::Sender<Reply>,
}

impl SessionLogs {
    /// The Device's logs, once the session has asked and the Device has
    /// answered; [`LogsUnavailable::NotConnected`] if the session ends first.
    /// Does not give up by itself ([`LogRequester::request`] does).
    pub(crate) async fn request(&self) -> Result<DeviceLogs, LogsUnavailable> {
        let (reply, answer) = oneshot::channel();
        self.requests
            .send(reply)
            .await
            .map_err(|_| LogsUnavailable::NotConnected)?;
        answer.await.map_err(|_| LogsUnavailable::NotConnected)?
    }
}

/// The requests for the logs that a session has yet to pass on to the Device.
#[derive(Debug)]
pub(crate) struct LogRequests {
    sender: mpsc::Sender<Reply>,
    receiver: mpsc::Receiver<Reply>,
}

impl LogRequests {
    pub(crate) fn new() -> Self {
        let (sender, receiver) = mpsc::channel(REQUEST_QUEUE);
        Self { sender, receiver }
    }

    pub(crate) fn handle(&self) -> SessionLogs {
        SessionLogs {
            requests: self.sender.clone(),
        }
    }

    /// The next request; cancel-safe.
    pub(crate) async fn next(&mut self) -> Option<Reply> {
        self.receiver.recv().await
    }
}

/// Who waits for the Device's logs, and the answer so far. The Device answers
/// one request at a time and requests that arrive while it is busy share the
/// answer, so one answer goes to everyone waiting.
#[derive(Debug, Default)]
pub(crate) struct AwaitingLogs {
    state: Mutex<Awaiting>,
}

#[derive(Debug, Default)]
struct Awaiting {
    waiting: Vec<Reply>,
    answer: LogsAssembler,
}

impl AwaitingLogs {
    /// `reply` waits for the next complete answer.
    pub(crate) fn wait(&self, reply: Reply) {
        let mut state = self.lock();
        // Those who gave up are not waited for.
        state.waiting.retain(|waiting| !waiting.is_closed());
        state.waiting.push(reply);
    }

    /// Takes in a part of the Device's answer. When it completes the answer,
    /// gives it to everyone waiting; when the answer is more than the Tray
    /// app takes in, tells them that it is not.
    pub(crate) fn part(&self, part: LogsPart) {
        let mut state = self.lock();
        let outcome = match state.answer.push(part) {
            Ok(None) => return,
            Ok(Some(logs)) => {
                tracing::info!(
                    bytes = logs.text.len(),
                    crash_reports = logs.crash_reports.len(),
                    "the Device's logs arrived"
                );
                Ok(logs)
            }
            Err(error) => {
                tracing::warn!(%error, "the Device's logs are refused");
                Err(LogsUnavailable::Rejected)
            }
        };
        for reply in std::mem::take(&mut state.waiting) {
            // Someone who gave up has nothing more to hear.
            let _ = reply.send(outcome.clone());
        }
    }

    fn lock(&self) -> MutexGuard<'_, Awaiting> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
