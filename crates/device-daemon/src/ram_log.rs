//! The Device's logs, in RAM only.
//!
//! A [`RamLog`] is a ring of whole log lines holding at most
//! [`DEFAULT_CAPACITY`](RamLog::DEFAULT_CAPACITY) bytes: when a line does not
//! fit, the oldest lines go. It fills from the Device daemon's own `tracing`
//! events ([`RamLog::layer`]) and from the lines the Device app sends over the
//! local socket ([`RamLog::push_app_line`], tagged `app`). A reboot clears it;
//! Save diagnostics fetches it over the connection, in parts
//! ([`RamLog::chunks`]) that share the ring's lines instead of copying them.

use protocol::local::MAX_APP_LOG_LINE;
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tracing::Subscriber;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::registry::LookupSpan;

/// Marks a line as the Device app's.
const APP_TAG: &str = "[app] ";

/// A ring of log lines in RAM. Cloning gives another handle to the same ring.
#[derive(Debug, Clone)]
pub struct RamLog {
    ring: Arc<Mutex<Ring>>,
}

#[derive(Debug)]
struct Ring {
    /// Shared, so a snapshot for Save diagnostics holds the lines without
    /// copying their text.
    lines: VecDeque<Arc<str>>,
    /// The bytes of all `lines`, line ends included.
    bytes: usize,
    capacity: usize,
}

impl Ring {
    /// Keeps `line` (without its line end), dropping the oldest lines until
    /// it fits. A line longer than the whole ring is cut to fit.
    fn push(&mut self, line: &str) {
        let mut line = line.to_owned();
        let room = self.capacity.saturating_sub(1);
        if line.len() > room {
            let end = (0..=room)
                .rev()
                .find(|&end| line.is_char_boundary(end))
                .unwrap_or(0);
            line.truncate(end);
        }
        line.push('\n');
        let line: Arc<str> = line.into();
        while self.bytes + line.len() > self.capacity {
            let Some(oldest) = self.lines.pop_front() else {
                break;
            };
            self.bytes -= oldest.len();
        }
        self.bytes += line.len();
        self.lines.push_back(line);
    }
}

impl RamLog {
    /// How much the Device keeps: 8 MiB.
    pub const DEFAULT_CAPACITY: usize = 8 * 1024 * 1024;

    /// An empty ring of [`DEFAULT_CAPACITY`](Self::DEFAULT_CAPACITY) bytes.
    pub fn new() -> Self {
        Self::with_capacity(Self::DEFAULT_CAPACITY)
    }

    /// An empty ring of at most `capacity` bytes.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            ring: Arc::new(Mutex::new(Ring {
                lines: VecDeque::new(),
                bytes: 0,
                capacity,
            })),
        }
    }

    /// A `tracing` layer that writes every event it is given into the ring,
    /// formatted as a line without colors.
    pub fn layer<S>(&self) -> impl tracing_subscriber::Layer<S> + use<S>
    where
        S: Subscriber + for<'a> LookupSpan<'a>,
    {
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(self.clone())
    }

    /// Keeps `line`, one the Device app formatted and sent, tagged `app`. A
    /// line end inside it becomes a space, so it stays one line, and a line
    /// longer than [`MAX_APP_LOG_LINE`] bytes is cut there (the Device app
    /// cuts its lines too; this is for one that does not).
    pub fn push_app_line(&self, line: &str) {
        let mut end = line.len().min(MAX_APP_LOG_LINE);
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        let line = line[..end].replace(['\r', '\n'], " ");
        self.lock().push(&format!("{APP_TAG}{line}"));
    }

    /// Everything in the ring, oldest line first, each ending in a line end.
    pub fn text(&self) -> String {
        let ring = self.lock();
        let mut text = String::with_capacity(ring.bytes);
        ring.lines.iter().for_each(|line| text.push_str(line));
        text
    }

    /// Everything in the ring as it is now, oldest line first, in pieces of at
    /// most `max` bytes (at least 4, so any character fits), cut between
    /// characters but not necessarily between lines; the pieces put together
    /// are [`text`](Self::text). The pieces are made one by one as they are
    /// asked for, from a snapshot of the ring's lines, so the ring's text is
    /// never copied whole and later lines do not change the snapshot.
    pub fn chunks(&self, max: usize) -> Chunks {
        Chunks {
            lines: self
                .lock()
                .lines
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .into_iter(),
            rest: None,
            max: max.max(4),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Ring> {
        // Pushing a line leaves the ring consistent at every step that could
        // panic, so a poisoned lock is as good as any.
        self.ring.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The pieces of a snapshot of a [`RamLog`] ([`RamLog::chunks`]).
#[derive(Debug)]
pub struct Chunks {
    lines: std::vec::IntoIter<Arc<str>>,
    /// The line that was cut, and where its rest starts.
    rest: Option<(Arc<str>, usize)>,
    max: usize,
}

impl Iterator for Chunks {
    type Item = String;

    fn next(&mut self) -> Option<String> {
        let mut chunk = String::new();
        while chunk.len() < self.max {
            let room = self.max - chunk.len();
            let Some((line, start)) = self
                .rest
                .take()
                .or_else(|| self.lines.next().map(|line| (line, 0)))
            else {
                break;
            };
            let remaining = &line[start..];
            if remaining.len() <= room {
                chunk.push_str(remaining);
                continue;
            }
            let mut end = room;
            while !remaining.is_char_boundary(end) {
                end -= 1;
            }
            chunk.push_str(&remaining[..end]);
            self.rest = Some((Arc::clone(&line), start + end));
            break;
        }
        (!chunk.is_empty()).then_some(chunk)
    }
}

impl Default for RamLog {
    fn default() -> Self {
        Self::new()
    }
}

/// Writes what one event formats to into the ring, line by line.
#[derive(Debug)]
pub struct RamWriter {
    log: RamLog,
    /// The part of a line that has not ended yet.
    pending: Vec<u8>,
}

impl io::Write for RamWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(buf);
        while let Some(end) = self.pending.iter().position(|&byte| byte == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            let text = String::from_utf8_lossy(&line[..end]);
            self.log.lock().push(&text);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for RamWriter {
    fn drop(&mut self) {
        // A line that never got its end still counts.
        if !self.pending.is_empty() {
            let text = String::from_utf8_lossy(&self.pending).into_owned();
            self.log.lock().push(&text);
        }
    }
}

impl<'a> MakeWriter<'a> for RamLog {
    type Writer = RamWriter;

    fn make_writer(&'a self) -> RamWriter {
        RamWriter {
            log: self.clone(),
            pending: Vec::new(),
        }
    }
}
