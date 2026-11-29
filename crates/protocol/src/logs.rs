//! The Device's logs as they travel to the Tray app for Save diagnostics.
//!
//! The Device answers a request ([`TrayMessage::RequestLogs`](crate::TrayMessage::RequestLogs))
//! in parts, one message each: pieces of log text of at most
//! [`MAX_LOGS_PART_TEXT`] bytes, then the crash reports, then
//! [`LogsPart::End`]. So the connection's heartbeats go out between the parts
//! and the Tray app hears something every few milliseconds, however much the
//! Device has kept (8 MiB when its RAM log is full); a single message of that
//! size would hold everything up for as long as the link takes to carry it,
//! and the other side would count the connection as dead after 3 seconds.
//!
//! The Tray app puts the parts together with a [`LogsAssembler`], which also
//! bounds what it takes in.

use serde::{Deserialize, Serialize};
use std::fmt;

/// The most bytes of log text one [`LogsPart::Text`] carries.
pub const MAX_LOGS_PART_TEXT: usize = 64 * 1024;

/// The most bytes of log text and crash reports together that one answer may
/// carry; more is refused ([`LogsError::TooMuch`]). The Device keeps at most
/// 8 MiB of log text, so this leaves room.
pub const MAX_LOGS_TOTAL: usize = 16 * 1024 * 1024;

/// The most crash reports one answer carries.
pub const MAX_CRASH_REPORTS: usize = 5;

/// The most bytes of one crash report's text.
pub const MAX_CRASH_REPORT_LEN: usize = 32 * 1024;

/// The most bytes of a crash report's name.
pub const MAX_CRASH_REPORT_NAME: usize = 96;

/// Why a crash report cannot be made or read.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum CrashReportError {
    #[error("a crash report's name is empty")]
    NameEmpty,
    #[error("a crash report's name is longer than {MAX_CRASH_REPORT_NAME} bytes")]
    NameTooLong,
    #[error(
        "a crash report's name may hold only letters, digits, '-', '_' and '.', and not start with '.'"
    )]
    NameCharacters,
    #[error("a crash report's text is longer than {MAX_CRASH_REPORT_LEN} bytes")]
    TextTooLong,
}

/// A crash report the Device kept across a reboot: a program panicked.
///
/// The name is a plain file name (no folders, so it names a file wherever the
/// Tray app puts it), and the text is at most [`MAX_CRASH_REPORT_LEN`] bytes:
/// both are checked when it is made and when it is read from a message.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "UncheckedCrashReport")]
pub struct CrashReport {
    name: String,
    text: String,
}

impl CrashReport {
    /// The crash report `name` with `text`; refused unless both are within
    /// their limits.
    pub fn new(name: impl Into<String>, text: impl Into<String>) -> Result<Self, CrashReportError> {
        let (name, text) = (name.into(), text.into());
        if name.is_empty() {
            return Err(CrashReportError::NameEmpty);
        }
        if name.len() > MAX_CRASH_REPORT_NAME {
            return Err(CrashReportError::NameTooLong);
        }
        let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.');
        if !name.bytes().all(plain) || name.starts_with('.') {
            return Err(CrashReportError::NameCharacters);
        }
        if text.len() > MAX_CRASH_REPORT_LEN {
            return Err(CrashReportError::TextTooLong);
        }
        Ok(Self { name, text })
    }

    /// Like [`new`](Self::new), with `text` cut to the length that fits
    /// instead of refused.
    pub fn cut(name: impl Into<String>, mut text: String) -> Result<Self, CrashReportError> {
        if text.len() > MAX_CRASH_REPORT_LEN {
            let end = (0..=MAX_CRASH_REPORT_LEN)
                .rev()
                .find(|&end| text.is_char_boundary(end))
                .unwrap_or(0);
            text.truncate(end);
        }
        Self::new(name, text)
    }

    /// The file name, `crash-<time>-<program>.txt` as the Device writes it.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

impl fmt::Debug for CrashReport {
    /// The name and the size, not the text: what a crash report says is not
    /// for log lines.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CrashReport({}, {} bytes)", self.name, self.text.len())
    }
}

/// A [`CrashReport`] as read from a message, before it is checked: the same
/// fields in the same order.
#[derive(Deserialize)]
struct UncheckedCrashReport {
    name: String,
    text: String,
}

impl TryFrom<UncheckedCrashReport> for CrashReport {
    type Error = CrashReportError;

    fn try_from(unchecked: UncheckedCrashReport) -> Result<Self, CrashReportError> {
        Self::new(unchecked.name, unchecked.text)
    }
}

/// One part of the Device's answer to a request for its logs.
///
/// The text is at most [`MAX_LOGS_PART_TEXT`] bytes (checked when read).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "UncheckedLogsPart")]
pub enum LogsPart {
    /// The next piece of log text, oldest first. The pieces follow one another
    /// without a gap; a piece may end in the middle of a line.
    Text(String),
    /// A crash report; they follow the text.
    Crash(CrashReport),
    /// The answer is complete.
    End,
}

impl fmt::Debug for LogsPart {
    /// The size of a piece of text, not the text: it is up to 64 KiB of the
    /// Device's logs, and messages are logged in readable form.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => write!(f, "Text({} bytes)", text.len()),
            Self::Crash(report) => write!(f, "Crash({report:?})"),
            Self::End => f.write_str("End"),
        }
    }
}

/// A [`LogsPart`] as read from a message, before it is checked: the same
/// variants in the same order.
#[derive(Deserialize)]
enum UncheckedLogsPart {
    Text(String),
    Crash(CrashReport),
    End,
}

/// A piece of log text longer than [`MAX_LOGS_PART_TEXT`] bytes.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("a piece of log text is longer than {MAX_LOGS_PART_TEXT} bytes")]
pub struct LogsPartTooLong;

impl TryFrom<UncheckedLogsPart> for LogsPart {
    type Error = LogsPartTooLong;

    fn try_from(unchecked: UncheckedLogsPart) -> Result<Self, LogsPartTooLong> {
        Ok(match unchecked {
            UncheckedLogsPart::Text(text) if text.len() > MAX_LOGS_PART_TEXT => {
                return Err(LogsPartTooLong);
            }
            UncheckedLogsPart::Text(text) => Self::Text(text),
            UncheckedLogsPart::Crash(report) => Self::Crash(report),
            UncheckedLogsPart::End => Self::End,
        })
    }
}

/// The Device's logs, put together from the parts of an answer.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct DeviceLogs {
    /// The log lines of the Device daemon and the Device app (the app's
    /// tagged `app`), oldest first, each ending in a line end.
    pub text: String,
    /// The crash reports that survived reboots, oldest first.
    pub crash_reports: Vec<CrashReport>,
}

impl fmt::Debug for DeviceLogs {
    /// The sizes, not the text: up to 8 MiB of it must not end up in a log
    /// line.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceLogs")
            .field("text_bytes", &self.text.len())
            .field("crash_reports", &self.crash_reports)
            .finish()
    }
}

/// Why an answer cannot be put together.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum LogsError {
    #[error("the answer holds more than {MAX_LOGS_TOTAL} bytes")]
    TooMuch,
    #[error("the answer holds more than {MAX_CRASH_REPORTS} crash reports")]
    TooManyCrashReports,
}

/// Puts the parts of one answer together, refusing more than the limits allow.
/// Feed it every [`LogsPart`] that arrives, in order; it starts over after each
/// [`LogsPart::End`] and after an error.
#[derive(Debug, Default)]
pub struct LogsAssembler {
    logs: DeviceLogs,
    /// The bytes of text and crash reports so far.
    bytes: usize,
}

impl LogsAssembler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes in `part`: the finished logs after [`LogsPart::End`], otherwise
    /// `None`.
    pub fn push(&mut self, part: LogsPart) -> Result<Option<DeviceLogs>, LogsError> {
        match self.take_in(part) {
            Ok(finished) => Ok(finished),
            Err(error) => {
                *self = Self::default();
                Err(error)
            }
        }
    }

    fn take_in(&mut self, part: LogsPart) -> Result<Option<DeviceLogs>, LogsError> {
        match part {
            LogsPart::Text(text) => {
                self.add_bytes(text.len())?;
                self.logs.text.push_str(&text);
            }
            LogsPart::Crash(report) => {
                if self.logs.crash_reports.len() >= MAX_CRASH_REPORTS {
                    return Err(LogsError::TooManyCrashReports);
                }
                self.add_bytes(report.text().len())?;
                self.logs.crash_reports.push(report);
            }
            LogsPart::End => return Ok(Some(std::mem::take(self).logs)),
        }
        Ok(None)
    }

    fn add_bytes(&mut self, more: usize) -> Result<(), LogsError> {
        self.bytes = self.bytes.saturating_add(more);
        if self.bytes > MAX_LOGS_TOTAL {
            return Err(LogsError::TooMuch);
        }
        Ok(())
    }
}
