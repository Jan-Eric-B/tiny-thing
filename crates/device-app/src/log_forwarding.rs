//! The Device app's logs go to the Device daemon, which keeps them in RAM with
//! its own (tagged `app`): the Device app writes no log files.
//!
//! [`layer`] formats every `tracing` event as one line and puts it in a bounded
//! queue that [`daemon_link`](crate::daemon_link) sends over the local socket.
//! The queue is lossy: when it is full (the socket is slow or the Device daemon
//! is away) new lines are dropped, so logging never waits for anything.
//!
//! The protocol's own debug lines (`protocol` target, see the `protocol`
//! crate) are left out: sending a line would log that it was sent, and that
//! line would be sent in turn.

use protocol::local::MAX_APP_LOG_LINE;
use std::io;
use tokio::sync::mpsc;
use tracing::Subscriber;
use tracing_subscriber::Layer;
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::registry::LookupSpan;

/// The target of the protocol's own debug lines.
const PROTOCOL_TARGET: &str = "protocol";

/// How many lines may wait for the local socket.
pub const LOG_QUEUE: usize = 256;

/// A `tracing` layer that turns every event into a line (without colors, a
/// line end or more than [`MAX_APP_LOG_LINE`] bytes) in the returned queue.
pub fn layer<S>() -> (impl Layer<S> + use<S>, mpsc::Receiver<String>)
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    let (lines, queue) = mpsc::channel(LOG_QUEUE);
    let layer = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(LineQueue(lines))
        .with_filter(filter_fn(|metadata| metadata.target() != PROTOCOL_TARGET));
    (layer, queue)
}

#[derive(Debug, Clone)]
struct LineQueue(mpsc::Sender<String>);

impl<'a> MakeWriter<'a> for LineQueue {
    type Writer = LineWriter;

    fn make_writer(&'a self) -> LineWriter {
        LineWriter {
            queue: self.0.clone(),
            text: Vec::new(),
        }
    }
}

/// Collects what one event formats to and queues it as a line when done.
#[derive(Debug)]
struct LineWriter {
    queue: mpsc::Sender<String>,
    text: Vec<u8>,
}

impl io::Write for LineWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.text.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for LineWriter {
    fn drop(&mut self) {
        let text = String::from_utf8_lossy(&self.text);
        let mut line = text.trim_end_matches(['\r', '\n']).to_owned();
        if line.len() > MAX_APP_LOG_LINE {
            let end = (0..=MAX_APP_LOG_LINE)
                .rev()
                .find(|&end| line.is_char_boundary(end))
                .unwrap_or(0);
            line.truncate(end);
        }
        // Full (or nobody listens any more): the line is dropped.
        let _ = self.queue.try_send(line);
    }
}
