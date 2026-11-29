//! Crash reports of the Device programs.
//!
//! The Device keeps its logs in RAM, which a reboot clears; a crash report is
//! the one thing that survives. A program that panics writes a small file into
//! its [`CrashDir`] ([`install_panic_hook`]); the Device daemon sends the files
//! with the logs for Save diagnostics. Only the newest few are kept
//! ([`MAX_CRASH_FILES`]), each cut to a small size, so the folder never grows.

use protocol::{CrashReport, MAX_CRASH_REPORT_LEN, MAX_CRASH_REPORTS};
use std::backtrace::Backtrace;
use std::fs;
use std::io::{self, Write};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// How many crash report files a [`CrashDir`] keeps: the newest.
pub const MAX_CRASH_FILES: usize = MAX_CRASH_REPORTS;

const PREFIX: &str = "crash-";
const SUFFIX: &str = ".txt";

/// The folder crash reports are written to.
#[derive(Debug, Clone)]
pub struct CrashDir {
    path: PathBuf,
}

impl CrashDir {
    /// The crash reports in `path`, made when the first one is written.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Writes `text`, cut to [`MAX_CRASH_REPORT_LEN`] bytes, as a new crash
    /// report of `program`, then deletes the oldest reports beyond
    /// [`MAX_CRASH_FILES`]. Returns the file's path. Files that are not crash
    /// reports are left alone.
    pub fn write(&self, program: &str, text: &str) -> io::Result<PathBuf> {
        fs::create_dir_all(&self.path)?;
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let text = cut(text, MAX_CRASH_REPORT_LEN);
        // Names sort by time, then by the counter for reports of one second,
        // which goes on after the highest one there is (a pruned report must
        // not make its number free again).
        let (path, mut file) = (self.next_count(seconds)..)
            .find_map(|count| {
                let path = self.path.join(format!(
                    "{PREFIX}{seconds:010}-{count:02}-{program}{SUFFIX}"
                ));
                match fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                {
                    Ok(file) => Some(Ok((path, file))),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => None,
                    Err(error) => Some(Err(error)),
                }
            })
            .ok_or_else(|| io::Error::other("no free crash report name"))??;
        file.write_all(text.as_bytes())?;
        self.prune();
        Ok(path)
    }

    /// The counter after the highest one of the reports made in `seconds`.
    fn next_count(&self, seconds: u64) -> u32 {
        let own = format!("{PREFIX}{seconds:010}-");
        self.files()
            .iter()
            .filter_map(|(name, _)| name.strip_prefix(&own)?.get(..2)?.parse::<u32>().ok())
            .max()
            .map_or(0, |highest| highest + 1)
    }

    /// The crash reports kept, the oldest first, each cut to
    /// [`MAX_CRASH_REPORT_LEN`] bytes. A file that cannot be read, or whose
    /// name is not one a crash report may have, is left out.
    pub fn reports(&self) -> Vec<CrashReport> {
        self.files()
            .into_iter()
            .filter_map(|(name, path)| {
                let text = fs::read_to_string(path).ok()?;
                CrashReport::cut(name, text).ok()
            })
            .collect()
    }

    /// The names and paths of the crash report files, the oldest first.
    fn files(&self) -> Vec<(String, PathBuf)> {
        let Ok(entries) = fs::read_dir(&self.path) else {
            return Vec::new();
        };
        let mut files: Vec<(String, PathBuf)> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                (name.starts_with(PREFIX) && name.ends_with(SUFFIX)).then(|| (name, entry.path()))
            })
            .collect();
        files.sort();
        files
    }

    fn prune(&self) {
        let files = self.files();
        let excess = files.len().saturating_sub(MAX_CRASH_FILES);
        for (name, path) in files.into_iter().take(excess) {
            if let Err(error) = fs::remove_file(&path) {
                tracing::warn!(%error, name, "cannot delete an old crash report");
            }
        }
    }

    /// The folder.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// `text` cut to at most `limit` bytes, at a character boundary.
fn cut(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let end = (0..=limit)
        .rev()
        .find(|&end| text.is_char_boundary(end))
        .unwrap_or(0);
    &text[..end]
}

/// What a crash report of `program` at `version` says about the panic `info`:
/// the program, where, why, and the backtrace of the thread.
fn report_text(program: &str, version: &str, info: &PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    let reason = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("(no message)");
    let place = info
        .location()
        .map_or_else(|| "an unknown place".to_owned(), ToString::to_string);
    let thread = std::thread::current();
    format!(
        "{program} {version} panicked in thread {} at {place}:\n{reason}\n\nBacktrace:\n{}\n",
        thread.name().unwrap_or("(unnamed)"),
        Backtrace::force_capture()
    )
}

/// Makes a panic in this program write a crash report of `program` at
/// `version` into `crashes` (after the hook that ran before this one, so the
/// message still reaches the log and the error output as it did). Call it once,
/// early in `main`.
pub fn install_panic_hook(crashes: CrashDir, program: &'static str, version: &'static str) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        let text = report_text(program, version, info);
        tracing::error!("{}", text.lines().take(2).collect::<Vec<_>>().join(" "));
        if let Err(error) = crashes.write(program, &text) {
            tracing::error!(%error, "cannot write the crash report");
        }
    }));
}
