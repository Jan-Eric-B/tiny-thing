//! The Tray app's log files: rolling, and never more than a fixed size.
//!
//! A [`RollingLog`] writes to `tinything.log` in its folder. When the next
//! line would take that file past [`MAX_LOG_FILE_SIZE`], the file becomes
//! `tinything.1.log` (the one before it `tinything.2.log`, and so on), a new
//! `tinything.log` starts, and the oldest file beyond [`MAX_LOG_FILES`] is
//! deleted. A file is only ever cut between two lines, so all of them together
//! never take more than [`MAX_LOG_FILES`] times [`MAX_LOG_FILE_SIZE`] bytes.
//!
//! It plugs into `tracing_subscriber` as a [`MakeWriter`].

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tracing_subscriber::fmt::MakeWriter;

/// How many log files there are at most, the current one included.
pub const MAX_LOG_FILES: usize = 5;

/// How many bytes one log file holds at most.
pub const MAX_LOG_FILE_SIZE: u64 = 2 * 1024 * 1024;

/// The name of the log file being written; older ones carry a number
/// (`tinything.1.log`, the newest of them, up to `tinything.4.log`).
pub const LOG_FILE_STEM: &str = "tinything";

const LOG_FILE_EXTENSION: &str = "log";

/// Rolling log files in one folder. Cloning gives another handle to the same
/// files.
///
/// One process at a time: two Tray apps writing to the same folder would race
/// each other's renames and could lose lines or files. Nothing prevents a
/// second Tray app from starting yet (a single-instance guard is for a later
/// ticket); the Device daemon keeps its logs in RAM and is not concerned.
#[derive(Debug, Clone)]
pub struct RollingLog {
    files: Arc<Mutex<Files>>,
}

impl RollingLog {
    /// The log files in `folder` (made if it is not there), with the limits
    /// [`MAX_LOG_FILES`] and [`MAX_LOG_FILE_SIZE`]. Carries on in the current
    /// file if there is one.
    pub fn open(folder: impl Into<PathBuf>) -> io::Result<Self> {
        Self::with_limits(folder, MAX_LOG_FILES, MAX_LOG_FILE_SIZE)
    }

    /// Like [`open`](Self::open) with other limits: at most `max_files` files
    /// (at least 1) of at most `max_file_size` bytes. For tests.
    pub fn with_limits(
        folder: impl Into<PathBuf>,
        max_files: usize,
        max_file_size: u64,
    ) -> io::Result<Self> {
        let folder = folder.into();
        fs::create_dir_all(&folder)?;
        let (current, size) = open_current(&folder)?;
        Ok(Self {
            files: Arc::new(Mutex::new(Files {
                folder,
                max_files: max_files.max(1),
                max_file_size,
                current,
                size,
            })),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Files> {
        // A panic while writing leaves the files as they are on disk; the
        // next write carries on from the sizes it knows.
        self.files.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Debug)]
struct Files {
    folder: PathBuf,
    max_files: usize,
    max_file_size: u64,
    current: File,
    /// The bytes in `current`.
    size: u64,
}

impl Files {
    /// Appends `text` as one line, rolling over first if it does not fit.
    /// A line longer than a whole file is cut to fit one.
    fn append_line(&mut self, text: &[u8]) -> io::Result<()> {
        let room = usize::try_from(self.max_file_size).unwrap_or(usize::MAX);
        let mut line = cut_to(text, room.saturating_sub(1)).to_vec();
        line.push(b'\n');
        let length = line.len() as u64;
        let full = self.size > 0 && self.size + length > self.max_file_size;
        if full && self.roll_over().is_err() {
            // Something blocks the rotation (a rename Windows refuses because
            // someone has a file open, say). Losing the line or failing from
            // now on would be worse than losing the file's older lines: start
            // the current file over, which keeps it within its size, and try
            // the rotation again when it is next full. (Nothing is logged
            // about it: this is the log, and an event from here would come
            // back to it while it is locked.)
            self.start_over()?;
        }
        // One write, so the line is never in two places.
        self.current.write_all(&line)?;
        self.size += length;
        Ok(())
    }

    /// Empties the current file and carries on in it.
    fn start_over(&mut self) -> io::Result<()> {
        // By its path, not through the handle: a rotation that failed halfway
        // may have moved the file the handle belongs to.
        File::create(file_path(&self.folder, 0))?;
        let (current, size) = open_current(&self.folder)?;
        self.current = current;
        self.size = size;
        Ok(())
    }

    /// The current file becomes `.1`, every older one moves up by one, and
    /// the one beyond `max_files` goes.
    fn roll_over(&mut self) -> io::Result<()> {
        let path = |number: usize| file_path(&self.folder, number);
        let oldest = self.max_files - 1;
        if oldest == 0 {
            // A single file: it starts over.
            self.current = File::create(path(0))?;
            self.size = 0;
            return Ok(());
        }
        match fs::remove_file(path(oldest)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        for number in (0..oldest).rev() {
            match fs::rename(path(number), path(number + 1)) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        let (current, size) = open_current(&self.folder)?;
        self.current = current;
        self.size = size;
        Ok(())
    }
}

fn file_path(folder: &Path, number: usize) -> PathBuf {
    let name = if number == 0 {
        format!("{LOG_FILE_STEM}.{LOG_FILE_EXTENSION}")
    } else {
        format!("{LOG_FILE_STEM}.{number}.{LOG_FILE_EXTENSION}")
    };
    folder.join(name)
}

/// The current file, opened for appending, and what it already holds.
fn open_current(folder: &Path) -> io::Result<(File, u64)> {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(file_path(folder, 0))?;
    let size = file.metadata()?.len();
    Ok((file, size))
}

/// `text` cut to at most `limit` bytes, not in the middle of a character.
fn cut_to(text: &[u8], limit: usize) -> &[u8] {
    if text.len() <= limit {
        return text;
    }
    // A UTF-8 continuation byte starts with the bits 10: back up to the
    // start of the character.
    let mut end = limit;
    while end > 0 && (text[end] & 0b1100_0000) == 0b1000_0000 {
        end -= 1;
    }
    &text[..end]
}

impl<'a> MakeWriter<'a> for RollingLog {
    type Writer = LineWriter;

    fn make_writer(&'a self) -> LineWriter {
        LineWriter {
            log: self.clone(),
            pending: Vec::new(),
        }
    }
}

/// Collects what is written to it and appends it to the files line by line, so
/// a line given in several writes still goes to one file.
#[derive(Debug)]
pub struct LineWriter {
    log: RollingLog,
    /// The part of a line that has not ended yet.
    pending: Vec<u8>,
}

impl LineWriter {
    fn append(&self, text: &[u8]) {
        // Logging is best effort: a full disk must not stop the Tray app.
        let _ = self.log.lock().append_line(text);
    }
}

impl Write for LineWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(buf);
        while let Some(end) = self.pending.iter().position(|&byte| byte == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            self.append(&line[..end]);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for LineWriter {
    fn drop(&mut self) {
        // A line that never got its end still counts.
        if !self.pending.is_empty() {
            let pending = std::mem::take(&mut self.pending);
            self.append(&pending);
        }
    }
}
