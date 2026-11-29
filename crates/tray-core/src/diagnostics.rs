//! Save diagnostics: the logs of the Tray app and of the Device in one archive,
//! for troubleshooting.
//!
//! The archive is a zip holding
//!
//! - `tray/*.log`: the Tray app's log files ([`RollingLog`](crate::log_files::RollingLog)),
//!   the newest first,
//! - `device/device.log`: what the Device keeps in RAM (the Device daemon's
//!   lines and the Device app's, tagged `app`), and `device/crash-*.txt`: the
//!   crash reports that survived reboots,
//! - `README.txt`: what the files are, and what is missing and why.
//!
//! Whatever is missing, the rest is saved: with No link, or a Device that does
//! not answer, the Tray app's logs still come out; with the Tray app's log
//! files off (no folder to write them to) the Device's do. The README and the
//! [`DiagnosticsReport`] say what is missing and why, so it never goes
//! unnoticed.

use crate::clock::{CivilDate, ComputerClock};
use crate::{LogRequester, LogsUnavailable};
use protocol::DeviceLogs;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use zip::CompressionMethod;
use zip::write::{SimpleFileOptions, ZipWriter};

/// Where the Tray app's logs are, or why there are none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayLogs {
    /// The folder the log files are written to.
    Folder(PathBuf),
    /// Logging to files is off, for this reason (the log folder could not be
    /// opened, say).
    Unavailable(String),
}

/// Whether the Device's logs are in the archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevicePart {
    Included,
    /// The Device's logs could not be had, for this reason.
    Missing(LogsUnavailable),
}

/// What [`save_diagnostics`] made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticsReport {
    pub device: DevicePart,
    /// What is missing from the Tray part, as sentences: no log files because
    /// logging to files is off, or none yet, or a file that could not be read.
    pub tray_problems: Vec<String>,
}

impl DiagnosticsReport {
    /// Everything missing from the archive, as sentences the user can read:
    /// the Tray app's problems, then the Device's.
    pub fn problems(&self) -> Vec<String> {
        let mut problems = self.tray_problems.clone();
        if let DevicePart::Missing(reason) = self.device {
            problems.push(device_problem(reason));
        }
        problems
    }
}

fn device_problem(reason: LogsUnavailable) -> String {
    format!("The Device's logs are missing: {reason}.")
}

/// The name the archive is offered under: `tinything-diagnostics-` and the
/// computer's local date as `YYYY-MM-DD`, and `.zip`.
pub fn default_archive_name(clock: &impl ComputerClock) -> String {
    let now = clock.now();
    let since_epoch = now.utc.duration_since(UNIX_EPOCH).unwrap_or_default();
    let CivilDate {
        year, month, day, ..
    } = CivilDate::from_day(now.utc_offset.local_day(since_epoch));
    format!("tinything-diagnostics-{year:04}-{month:02}-{day:02}.zip")
}

/// Asks the Device for its logs and saves them with the Tray app's logs as the
/// archive `dest`. The Device part is missing when the Device cannot be asked
/// or does not answer within [`LOGS_TIMEOUT`](crate::LOGS_TIMEOUT); the Tray
/// app's logs are saved regardless, and the report says what is missing. Fails
/// only when the archive cannot be written.
pub async fn save_diagnostics(
    device: &LogRequester,
    tray: &TrayLogs,
    dest: &Path,
) -> io::Result<DiagnosticsReport> {
    let device_logs = device.request().await;
    let (tray, dest) = (tray.clone(), dest.to_owned());
    tokio::task::spawn_blocking(move || write_archive(&tray, device_logs, &dest))
        .await
        .map_err(io::Error::other)?
}

/// Writes the archive `dest` from the Tray app's logs and the Device's logs,
/// or the reason they are missing. The archive is written whole or not at all:
/// a failure leaves no half archive at `dest`.
fn write_archive(
    tray: &TrayLogs,
    device: Result<DeviceLogs, LogsUnavailable>,
    dest: &Path,
) -> io::Result<DiagnosticsReport> {
    let (tray_files, mut tray_problems) = tray_log_files(tray)?;
    let partial = partial_path(dest);
    let written = write_zip(&partial, &tray_files, &device, &mut tray_problems);
    match written.and_then(|()| fs::rename(&partial, dest)) {
        Ok(()) => Ok(DiagnosticsReport {
            device: match &device {
                Ok(_) => DevicePart::Included,
                Err(reason) => DevicePart::Missing(*reason),
            },
            tray_problems,
        }),
        Err(error) => {
            let _ = fs::remove_file(&partial);
            Err(error)
        }
    }
}

fn partial_path(dest: &Path) -> PathBuf {
    let mut name = dest.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

/// The log files of the Tray app, the newest first, and what is wrong when
/// there are none.
/// A log file: its name and where it is.
type LogFile = (String, PathBuf);

fn tray_log_files(tray: &TrayLogs) -> io::Result<(Vec<LogFile>, Vec<String>)> {
    let folder = match tray {
        TrayLogs::Folder(folder) => folder,
        TrayLogs::Unavailable(reason) => {
            return Ok((
                Vec::new(),
                vec![format!(
                    "The Tray app's logs are missing: it is not writing log files ({reason})."
                )],
            ));
        }
    };
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok((Vec::new(), vec![no_tray_logs()]));
        }
        Err(error) => return Err(error),
    };
    let mut files: Vec<LogFile> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            (name.ends_with(".log") && entry.path().is_file()).then(|| (name, entry.path()))
        })
        .collect();
    files.sort_by_key(|(name, _)| age_rank(name));
    let problems = if files.is_empty() {
        vec![no_tray_logs()]
    } else {
        Vec::new()
    };
    Ok((files, problems))
}

fn no_tray_logs() -> String {
    "The Tray app's logs are missing: it has no log files yet.".to_owned()
}

/// Sorts `tinything.log` first, then `tinything.1.log`, `tinything.2.log` and
/// so on (older and older), then any other log file by name.
fn age_rank(name: &str) -> (u32, String) {
    let stem = crate::log_files::LOG_FILE_STEM;
    let rank = if name == format!("{stem}.log") {
        Some(0)
    } else {
        name.strip_prefix(&format!("{stem}."))
            .and_then(|rest| rest.strip_suffix(".log"))
            .and_then(|digits| digits.parse::<u32>().ok())
            .filter(|&number| number > 0)
    };
    (rank.unwrap_or(u32::MAX), name.to_owned())
}

fn write_zip(
    path: &Path,
    tray_files: &[LogFile],
    device: &Result<DeviceLogs, LogsUnavailable>,
    tray_problems: &mut Vec<String>,
) -> io::Result<()> {
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut zip = ZipWriter::new(File::create(path)?);
    let start = |zip: &mut ZipWriter<File>, name: &str| -> io::Result<()> {
        zip.start_file(name, options).map_err(io::Error::other)
    };
    // The files are read before the README is written, so it can say which
    // could not be.
    let mut contents = Vec::new();
    for (name, path) in tray_files {
        match fs::read(path) {
            Ok(bytes) => contents.push((format!("tray/{name}"), bytes)),
            Err(error) => tray_problems.push(format!(
                "The Tray app's log file {name} is missing: it could not be read ({error})."
            )),
        }
    }
    start(&mut zip, "README.txt")?;
    zip.write_all(readme(tray_problems, device).as_bytes())?;
    for (name, bytes) in &contents {
        start(&mut zip, name)?;
        zip.write_all(bytes)?;
    }
    if let Ok(logs) = device {
        start(&mut zip, "device/device.log")?;
        zip.write_all(logs.text.as_bytes())?;
        let mut taken = HashSet::new();
        for report in &logs.crash_reports {
            let name = crash_entry_name(report.name(), &mut taken);
            start(&mut zip, &name)?;
            zip.write_all(report.text().as_bytes())?;
        }
    }
    zip.finish().map_err(io::Error::other)?;
    Ok(())
}

/// The archive entry for a crash report called `name`: in `device/`, named by
/// the last component of `name` with anything but letters, digits, `-`, `_` and
/// `.` replaced by `_` and no leading dots, so that it cannot name a place
/// outside `device/` however the Device spelled it; and a counter (`-2`, `-3`,
/// before the extension) when an earlier report in `taken` has the name. The
/// Device's names are checked when they are read, so this is a second line of
/// defense for a name from anywhere else.
fn crash_entry_name(name: &str, taken: &mut HashSet<String>) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let plain: String = last
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let plain = plain.trim_start_matches('.');
    let plain = if plain.is_empty() {
        "crash-report.txt"
    } else {
        plain
    };
    let (stem, extension) = plain
        .rsplit_once('.')
        .map_or((plain, String::new()), |(stem, extension)| {
            (stem, format!(".{extension}"))
        });
    let mut entry = format!("device/{plain}");
    let mut counter = 2;
    while !taken.insert(entry.clone()) {
        entry = format!("device/{stem}-{counter}{extension}");
        counter += 1;
    }
    entry
}

/// What the archive holds and what it does not.
fn readme(tray_problems: &[String], device: &Result<DeviceLogs, LogsUnavailable>) -> String {
    let mut text = String::from(
        "TinyThing diagnostics\n\
         \n\
         tray/    the Tray app's log files, tinything.log the newest\n\
         device/  the Device's logs (device.log) and the crash reports that survived a reboot (crash-*.txt)\n\
         \n",
    );
    for problem in tray_problems {
        text.push_str(problem);
        text.push('\n');
    }
    match device {
        Ok(logs) => {
            if logs.crash_reports.is_empty() {
                text.push_str("The Device has no crash reports.\n");
            }
        }
        Err(reason) => {
            text.push_str(&device_problem(*reason));
            text.push('\n');
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> String {
        crash_entry_name(name, &mut HashSet::new())
    }

    #[test]
    fn a_crash_report_stays_in_the_device_folder_whatever_it_is_called() {
        assert_eq!(entry("crash-1.txt"), "device/crash-1.txt");
        assert_eq!(entry("../x"), "device/x");
        assert_eq!(entry("../../etc/passwd"), "device/passwd");
        assert_eq!(entry("a\\b\\c.txt"), "device/c.txt");
        assert_eq!(entry("/abs.txt"), "device/abs.txt");
        assert_eq!(entry("C:evil.txt"), "device/C_evil.txt");
        assert_eq!(entry("..."), "device/crash-report.txt");
        assert_eq!(entry(".hidden"), "device/hidden");
        assert_eq!(entry(""), "device/crash-report.txt");
        assert_eq!(entry("a b\u{e9}.txt"), "device/a_b_.txt");
        assert_eq!(entry("dir/"), "device/crash-report.txt");
    }

    #[test]
    fn a_name_taken_gets_a_counter_before_the_extension() {
        let mut taken = HashSet::new();

        let names: Vec<String> = [
            "crash-1.txt",
            "crash-1.txt",
            "../crash-1.txt",
            "other",
            "other",
        ]
        .iter()
        .map(|name| crash_entry_name(name, &mut taken))
        .collect();

        assert_eq!(
            names,
            [
                "device/crash-1.txt",
                "device/crash-1-2.txt",
                "device/crash-1-3.txt",
                "device/other",
                "device/other-2"
            ]
        );
    }

    #[test]
    fn log_files_sort_newest_first() {
        let mut names = vec![
            "tinything.3.log",
            "tinything.log",
            "other.log",
            "tinything.10.log",
            "tinything.1.log",
            "tinything.2.log",
        ];

        names.sort_by_key(|name| age_rank(name));

        assert_eq!(
            names,
            [
                "tinything.log",
                "tinything.1.log",
                "tinything.2.log",
                "tinything.3.log",
                "tinything.10.log",
                "other.log"
            ]
        );
    }
}
