//! What the Device daemon hands over when the Tray app asks for the Device's
//! logs: the RAM log and the crash reports, in parts.

use crate::{Chunks, RamLog};
use device_crash::CrashDir;
use protocol::{CrashReport, LogsPart, MAX_LOGS_PART_TEXT};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The Device's logs: the RAM log and the crash reports.
#[derive(Debug, Clone, Default)]
pub(crate) struct Logs {
    ram: RamLog,
    crashes: Option<CrashDir>,
}

impl Logs {
    pub(crate) fn new(ram: RamLog, crashes: Option<CrashDir>) -> Self {
        Self { ram, crashes }
    }

    /// Keeps a line the Device app sent, tagged `app`.
    pub(crate) fn push_app_line(&self, line: &str) {
        self.ram.push_app_line(line);
    }

    /// The answer to a request for the logs, as it is now, to be sent part by
    /// part ([`LogStream`]). Reads the crash files, so it runs off the async
    /// threads; the RAM log is not copied, only its lines are shared.
    pub(crate) async fn stream(&self, answering: Answering) -> LogStream {
        let logs = self.clone();
        let collected = tokio::task::spawn_blocking(move || {
            let crash_reports = logs
                .crashes
                .as_ref()
                .map(CrashDir::reports)
                .unwrap_or_default();
            (logs.ram.chunks(MAX_LOGS_PART_TEXT), crash_reports)
        })
        .await;
        let (text, crash_reports) = collected.unwrap_or_else(|error| {
            tracing::error!(%error, "cannot collect the logs");
            (
                RamLog::with_capacity(0).chunks(MAX_LOGS_PART_TEXT),
                Vec::new(),
            )
        });
        LogStream {
            text,
            crash_reports: crash_reports.into(),
            _answering: answering,
        }
    }
}

/// An answer to a request for the logs: the text in parts, the crash reports,
/// then the end.
#[derive(Debug)]
pub(crate) struct LogStream {
    text: Chunks,
    crash_reports: VecDeque<CrashReport>,
    _answering: Answering,
}

impl LogStream {
    /// The next part. [`LogsPart::End`] ends the answer; do not ask again
    /// after it.
    pub(crate) fn next_part(&mut self) -> LogsPart {
        if let Some(text) = self.text.next() {
            return LogsPart::Text(text);
        }
        match self.crash_reports.pop_front() {
            Some(report) => LogsPart::Crash(report),
            None => LogsPart::End,
        }
    }
}

/// Says that an answer to a request for the logs is on its way, until it is
/// dropped: a request that comes meanwhile gets that answer too (the Tray app
/// passes the one answer to everyone waiting), and is not answered again.
#[derive(Debug)]
pub(crate) struct Answering(Arc<AtomicBool>);

impl Answering {
    /// Takes the place of the answer, unless there already is one.
    pub(crate) fn begin(flag: &Arc<AtomicBool>) -> Option<Self> {
        (!flag.swap(true, Ordering::AcqRel)).then(|| Self(Arc::clone(flag)))
    }
}

impl Drop for Answering {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
