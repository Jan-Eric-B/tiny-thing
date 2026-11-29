//! Seam 1: Save diagnostics. The Tray core asks the Device for its logs over
//! the connection, and saves them with its own logs as one archive. With No
//! link, or a Device that does not answer, the Tray app's logs are still saved
//! and the archive says the Device part is missing.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_crash::CrashDir;
use device_daemon::RamLog;
use protocol::{
    CrashReport, DeviceMessage, DeviceSettings, Handshake, LogsPart, MAX_LOGS_PART_TEXT,
    MessageReader, MessageWriter, SoftwareVersion, TrayMessage,
};
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};
use test_support::{
    PATIENCE, TempFolder, keep_clock_still, start_device_daemon, start_device_daemon_with_logs,
};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::time::Instant;
use tracing_subscriber::fmt::MakeWriter;
use tray_core::clock::{FakeClock, UtcOffset};
use tray_core::diagnostics::{DevicePart, TrayLogs, default_archive_name, save_diagnostics};
use tray_core::link::{FakeLinkWatcher, Link};
use tray_core::log_files::RollingLog;
use tray_core::media::FakeMediaSource;
use tray_core::volume::FakeVolumeControl;
use tray_core::{Connection, ConnectionState, LOGS_TIMEOUT, LogsUnavailable};

/// Runs `connection` in the background against `link`, and returns its state.
fn run(connection: Connection, link: &FakeLinkWatcher) -> watch::Receiver<ConnectionState> {
    let state = connection.state();
    let link = link.clone();
    tokio::spawn(async move {
        connection
            .run(
                &link,
                &FakeMediaSource::new(),
                &FakeVolumeControl::default(),
                &FakeClock::default(),
            )
            .await;
    });
    state
}

async fn reaches(state: &mut watch::Receiver<ConnectionState>, expected: ConnectionState) {
    let reached = tokio::time::timeout(PATIENCE, state.wait_for(|state| *state == expected))
        .await
        .is_ok();
    assert!(
        reached,
        "expected {expected:?}, still {:?}",
        *state.borrow()
    );
}

/// A folder with the Tray app's log files holding `lines`.
fn tray_logs(lines: &[&str]) -> TempFolder {
    let folder = TempFolder::new("tray-logs");
    let rolling = RollingLog::open(folder.path()).unwrap();
    for line in lines {
        let mut writer = rolling.make_writer();
        writeln!(writer, "{line}").unwrap();
    }
    folder
}

/// The Tray app's logs in `folder`.
fn folder(folder: &TempFolder) -> TrayLogs {
    TrayLogs::Folder(folder.path().to_owned())
}

/// The files in the archive at `path`: name and text.
fn archive(path: &Path) -> Vec<(String, String)> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    (0..archive.len())
        .map(|index| {
            let mut file = archive.by_index(index).unwrap();
            let mut text = String::new();
            file.read_to_string(&mut text).unwrap();
            (file.name().unwrap().into_owned(), text)
        })
        .collect()
}

fn text_of<'a>(files: &'a [(String, String)], name: &str) -> &'a str {
    &files
        .iter()
        .find(|(file, _)| file == name)
        .unwrap_or_else(|| panic!("no {name} in {:?}", names(files)))
        .1
}

fn names(files: &[(String, String)]) -> Vec<&str> {
    files.iter().map(|(name, _)| name.as_str()).collect()
}

#[tokio::test]
async fn save_diagnostics_holds_tray_and_device_logs() {
    let ram = RamLog::new();
    ram.push_app_line("2026-11-29T10:00:00Z  INFO device_app: drawing the clock");
    let crash_folder = TempFolder::new("device-crashes");
    let crashes = CrashDir::new(crash_folder.path());
    crashes
        .write("device-app", "panicked: the dial broke")
        .unwrap();
    let daemon = start_device_daemon_with_logs(ram, Some(crashes)).await;
    let connection = Connection::new(daemon.tray_address, DeviceSettings::default());
    let logs = connection.log_requester();
    let mut state = run(connection, &FakeLinkWatcher::new(Link::Present));
    reaches(&mut state, ConnectionState::Connected).await;
    let tray = tray_logs(&["tray started", "tray connected"]);
    let out = TempFolder::new("diagnostics-out");
    let dest = out.path().join("diagnostics.zip");

    let report = save_diagnostics(&logs, &folder(&tray), &dest)
        .await
        .unwrap();

    assert_eq!(report.device, DevicePart::Included);
    let files = archive(&dest);
    assert_eq!(
        text_of(&files, "tray/tinything.log"),
        "tray started\ntray connected\n"
    );
    assert!(
        text_of(&files, "device/device.log")
            .contains("[app] 2026-11-29T10:00:00Z  INFO device_app: drawing the clock")
    );
    let crash = files
        .iter()
        .find(|(name, _)| name.starts_with("device/crash-") && name.ends_with("-device-app.txt"))
        .unwrap_or_else(|| panic!("no crash report in {:?}", names(&files)));
    assert_eq!(crash.1, "panicked: the dial broke");
    assert!(!text_of(&files, "README.txt").contains("missing"));
}

#[tokio::test]
async fn with_no_link_it_still_saves_tray_logs_and_says_device_part_is_missing() {
    let daemon = start_device_daemon().await;
    let connection = Connection::new(daemon.tray_address, DeviceSettings::default());
    let logs = connection.log_requester();
    let mut state = run(connection, &FakeLinkWatcher::new(Link::Absent));
    reaches(&mut state, ConnectionState::NoLink).await;
    let tray = tray_logs(&["tray started"]);
    let out = TempFolder::new("diagnostics-out");
    let dest = out.path().join("diagnostics.zip");

    let report = save_diagnostics(&logs, &folder(&tray), &dest)
        .await
        .unwrap();

    assert_eq!(
        report.device,
        DevicePart::Missing(LogsUnavailable::NotConnected)
    );
    let files = archive(&dest);
    assert_eq!(text_of(&files, "tray/tinything.log"), "tray started\n");
    assert!(
        !names(&files).iter().any(|name| name.starts_with("device/")),
        "{:?}",
        names(&files)
    );
    let readme = text_of(&files, "README.txt");
    assert!(readme.contains("Device"), "{readme}");
    assert!(readme.contains("missing"), "{readme}");
    assert!(readme.contains("not connected"), "the reason: {readme}");
}

#[tokio::test]
async fn before_the_connection_has_ever_run_the_device_part_is_missing_too() {
    let connection = Connection::new(
        SocketAddr::from(([127, 0, 0, 1], 1)),
        DeviceSettings::default(),
    );
    let tray = tray_logs(&["tray started"]);
    let out = TempFolder::new("diagnostics-out");
    let dest = out.path().join("diagnostics.zip");

    let report = save_diagnostics(&connection.log_requester(), &folder(&tray), &dest)
        .await
        .unwrap();

    assert_eq!(
        report.device,
        DevicePart::Missing(LogsUnavailable::NotConnected)
    );
    assert!(dest.is_file());
}

/// A stand-in Device daemon that completes the Handshake and sends
/// heartbeats, but never answers a request for its logs.
async fn device_that_never_answers() -> SocketAddr {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, write) = stream.into_split();
        let mut reader = MessageReader::<_, TrayMessage>::new(read);
        let mut writer = MessageWriter::<_, DeviceMessage>::new(write);
        Handshake::current(SoftwareVersion::new(0, 1, 0))
            .exchange(&mut reader, &mut writer)
            .await
            .unwrap();
        let mut heartbeats = protocol::heartbeats();
        loop {
            tokio::select! {
                message = reader.recv() => {
                    if message.unwrap().is_none() {
                        return;
                    }
                }
                _ = heartbeats.tick() => {
                    writer.send(&DeviceMessage::Heartbeat).await.unwrap();
                }
            }
        }
    });
    address
}

#[tokio::test(start_paused = true)]
async fn a_device_that_does_not_answer_gives_missing_not_a_hang() {
    let still = keep_clock_still();
    let device = device_that_never_answers().await;
    let connection = Connection::new(device, DeviceSettings::default());
    let logs = connection.log_requester();
    let mut state = run(connection, &FakeLinkWatcher::new(Link::Present));
    reaches(&mut state, ConnectionState::Connected).await;
    let tray = tray_logs(&["tray started"]);
    let out = TempFolder::new("diagnostics-out");
    let dest = out.path().join("diagnostics.zip");

    // From here the clock runs on by itself whenever nothing else can run.
    let asked_at = Instant::now();
    drop(still);
    let report = save_diagnostics(&logs, &folder(&tray), &dest)
        .await
        .unwrap();

    assert_eq!(
        report.device,
        DevicePart::Missing(LogsUnavailable::NoAnswer)
    );
    assert_eq!(asked_at.elapsed(), LOGS_TIMEOUT, "it waits, then gives up");
    assert_eq!(LOGS_TIMEOUT, Duration::from_secs(5));
    let files = archive(&dest);
    assert_eq!(text_of(&files, "tray/tinything.log"), "tray started\n");
    assert!(text_of(&files, "README.txt").contains("did not answer"));
}

#[tokio::test]
async fn a_full_ring_arrives_whole_in_the_archive() {
    let ram = RamLog::new();
    for number in 0..10_000 {
        ram.push_app_line(&format!("number {number:06} {}", "x".repeat(1000)));
    }
    let expected = ram.text();
    let daemon = start_device_daemon_with_logs(ram, None).await;
    let connection = Connection::new(daemon.tray_address, DeviceSettings::default());
    let logs = connection.log_requester();
    let mut state = run(connection, &FakeLinkWatcher::new(Link::Present));
    reaches(&mut state, ConnectionState::Connected).await;
    let tray = tray_logs(&["tray started"]);
    let out = TempFolder::new("diagnostics-out");
    let dest = out.path().join("diagnostics.zip");

    let report = save_diagnostics(&logs, &folder(&tray), &dest)
        .await
        .unwrap();

    assert_eq!(report.device, DevicePart::Included);
    assert!(report.problems().is_empty(), "{:?}", report.problems());
    let files = archive(&dest);
    assert!(text_of(&files, "device/device.log") == expected);
}

#[tokio::test]
async fn no_tray_log_files_is_said_in_the_archive_not_an_error() {
    let daemon = start_device_daemon().await;
    let connection = Connection::new(daemon.tray_address, DeviceSettings::default());
    let logs = connection.log_requester();
    let mut state = run(connection, &FakeLinkWatcher::new(Link::Present));
    reaches(&mut state, ConnectionState::Connected).await;
    let empty = TempFolder::new("no-tray-logs");
    let out = TempFolder::new("diagnostics-out");
    let dest = out.path().join("diagnostics.zip");

    save_diagnostics(&logs, &folder(&empty), &dest)
        .await
        .unwrap();

    let files = archive(&dest);
    assert!(!names(&files).iter().any(|name| name.starts_with("tray/")));
    assert!(text_of(&files, "README.txt").contains("it has no log files yet"));
}

#[tokio::test]
async fn files_that_are_not_logs_are_left_out_of_the_archive() {
    let tray = tray_logs(&["tray started"]);
    std::fs::write(tray.path().join("settings.json"), "{}").unwrap();
    let logs = Connection::new(
        SocketAddr::from(([127, 0, 0, 1], 1)),
        DeviceSettings::default(),
    )
    .log_requester();
    let out = TempFolder::new("diagnostics-out");
    let dest = out.path().join("diagnostics.zip");

    save_diagnostics(&logs, &folder(&tray), &dest)
        .await
        .unwrap();

    let files = archive(&dest);
    assert!(
        !names(&files).iter().any(|name| name.contains("settings")),
        "{:?}",
        names(&files)
    );
}

#[test]
fn the_default_archive_name_has_the_computers_local_date() {
    // 23:30 UTC on 2026-11-24 (day 20 781 after 1970-01-01) is already the
    // 25th two hours east.
    let time = UNIX_EPOCH + Duration::from_secs(20_781 * 86_400 + 23 * 3600 + 1800);
    let clock = FakeClock::new(time, UtcOffset::from_seconds(2 * 3600).unwrap());

    assert_eq!(
        default_archive_name(&clock),
        "tinything-diagnostics-2026-11-25.zip"
    );
}

#[tokio::test]
async fn with_the_tray_app_not_writing_log_files_the_device_logs_are_saved_and_the_archive_says_why()
 {
    let daemon = start_device_daemon_with_logs(
        {
            let ram = RamLog::new();
            ram.push_app_line("device line");
            ram
        },
        None,
    )
    .await;
    let connection = Connection::new(daemon.tray_address, DeviceSettings::default());
    let logs = connection.log_requester();
    let mut state = run(connection, &FakeLinkWatcher::new(Link::Present));
    reaches(&mut state, ConnectionState::Connected).await;
    let out = TempFolder::new("diagnostics-out");
    let dest = out.path().join("diagnostics.zip");
    let off = TrayLogs::Unavailable("cannot create the log folder: access denied".to_owned());

    let report = save_diagnostics(&logs, &off, &dest).await.unwrap();

    assert_eq!(report.device, DevicePart::Included);
    assert_eq!(report.tray_problems.len(), 1);
    assert!(
        report.tray_problems[0].contains("access denied"),
        "{report:?}"
    );
    assert_eq!(report.problems(), report.tray_problems);
    let files = archive(&dest);
    assert!(text_of(&files, "device/device.log").contains("device line"));
    assert!(!names(&files).iter().any(|name| name.starts_with("tray/")));
    let readme = text_of(&files, "README.txt");
    assert!(readme.contains("not writing log files"), "{readme}");
    assert!(readme.contains("access denied"), "{readme}");
}

#[tokio::test]
async fn the_report_lists_everything_that_is_missing() {
    let out = TempFolder::new("diagnostics-out");
    let dest = out.path().join("diagnostics.zip");
    let logs = Connection::new(
        SocketAddr::from(([127, 0, 0, 1], 1)),
        DeviceSettings::default(),
    )
    .log_requester();

    let report = save_diagnostics(&logs, &TrayLogs::Unavailable("off".to_owned()), &dest)
        .await
        .unwrap();

    let problems = report.problems();
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(problems[0].contains("Tray app"), "{problems:?}");
    assert!(
        problems[1].contains("Device") && problems[1].contains("not connected"),
        "{problems:?}"
    );
    let files = archive(&dest);
    let readme = text_of(&files, "README.txt");
    assert!(
        problems
            .iter()
            .all(|problem| readme.contains(problem.as_str()))
    );
}

#[tokio::test]
async fn the_tray_logs_come_newest_first() {
    let tray = TempFolder::new("tray-logs");
    {
        // Small files, so the lines roll over into four of them.
        let rolling = RollingLog::with_limits(tray.path(), 5, 100).unwrap();
        for number in 0..16 {
            let mut writer = rolling.make_writer();
            writeln!(writer, "{number:0>40}").unwrap();
        }
    }
    let logs = Connection::new(
        SocketAddr::from(([127, 0, 0, 1], 1)),
        DeviceSettings::default(),
    )
    .log_requester();
    let out = TempFolder::new("diagnostics-out");
    let dest = out.path().join("diagnostics.zip");

    save_diagnostics(&logs, &folder(&tray), &dest)
        .await
        .unwrap();

    let files = archive(&dest);
    let tray_names: Vec<&str> = names(&files)
        .into_iter()
        .filter(|name| name.starts_with("tray/"))
        .collect();
    assert_eq!(
        tray_names,
        [
            "tray/tinything.log",
            "tray/tinything.1.log",
            "tray/tinything.2.log",
            "tray/tinything.3.log",
            "tray/tinything.4.log"
        ]
    );
    // The newest lines are in the first.
    assert!(text_of(&files, "tray/tinything.log").contains("0000000015"));
}

/// A log file that cannot be read says so in the README instead of turning up
/// as an empty file. (Windows: a file someone holds open without sharing.)
#[cfg(windows)]
#[tokio::test]
async fn a_log_file_that_cannot_be_read_is_said_in_the_readme_not_saved_empty() {
    use std::os::windows::fs::OpenOptionsExt;
    let tray = tray_logs(&["tray started"]);
    let locked_path = tray.path().join("tinything.1.log");
    std::fs::write(&locked_path, "older lines\n").unwrap();
    let _held = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&locked_path)
        .unwrap();
    let logs = Connection::new(
        SocketAddr::from(([127, 0, 0, 1], 1)),
        DeviceSettings::default(),
    )
    .log_requester();
    let out = TempFolder::new("diagnostics-out");
    let dest = out.path().join("diagnostics.zip");

    let report = save_diagnostics(&logs, &folder(&tray), &dest)
        .await
        .unwrap();

    assert!(
        report
            .tray_problems
            .iter()
            .any(|problem| problem.contains("tinything.1.log")
                && problem.contains("could not be read")),
        "{report:?}"
    );
    let files = archive(&dest);
    assert!(
        !names(&files).contains(&"tray/tinything.1.log"),
        "{:?}",
        names(&files)
    );
    assert_eq!(text_of(&files, "tray/tinything.log"), "tray started\n");
    assert!(text_of(&files, "README.txt").contains("tinything.1.log"));
}

/// A stand-in Device daemon that answers a request for its logs with `parts`,
/// as it is told, and sends heartbeats.
async fn device_answering_with(parts: Vec<LogsPart>) -> SocketAddr {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, write) = stream.into_split();
        let mut reader = MessageReader::<_, TrayMessage>::new(read);
        let mut writer = MessageWriter::<_, DeviceMessage>::new(write);
        Handshake::current(SoftwareVersion::new(0, 1, 0))
            .exchange(&mut reader, &mut writer)
            .await
            .unwrap();
        while let Ok(Some(message)) = reader.recv().await {
            if message == TrayMessage::RequestLogs {
                for part in &parts {
                    if writer
                        .send(&DeviceMessage::Logs(part.clone()))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
        }
    });
    address
}

#[tokio::test]
async fn crash_reports_with_the_same_name_do_not_overwrite_each_other_in_the_archive() {
    let crash = |text: &str| LogsPart::Crash(CrashReport::new("crash-1.txt", text).unwrap());
    let device = device_answering_with(vec![
        LogsPart::Text("a line\n".to_owned()),
        crash("first"),
        crash("second"),
        crash("third"),
        LogsPart::End,
    ])
    .await;
    let connection = Connection::new(device, DeviceSettings::default());
    let logs = connection.log_requester();
    let mut state = run(connection, &FakeLinkWatcher::new(Link::Present));
    reaches(&mut state, ConnectionState::Connected).await;
    let tray = tray_logs(&["tray started"]);
    let out = TempFolder::new("diagnostics-out");
    let dest = out.path().join("diagnostics.zip");

    save_diagnostics(&logs, &folder(&tray), &dest)
        .await
        .unwrap();

    let files = archive(&dest);
    assert_eq!(text_of(&files, "device/crash-1.txt"), "first");
    assert_eq!(text_of(&files, "device/crash-1-2.txt"), "second");
    assert_eq!(text_of(&files, "device/crash-1-3.txt"), "third");
}

#[tokio::test]
async fn a_device_that_never_stops_sending_is_refused_not_stored_without_bound() {
    // 20 MiB of text and no end: more than the Tray app takes in.
    let part = LogsPart::Text("x".repeat(MAX_LOGS_PART_TEXT));
    let device = device_answering_with(vec![part; 20 * 1024 * 1024 / MAX_LOGS_PART_TEXT]).await;
    let connection = Connection::new(device, DeviceSettings::default());
    let logs = connection.log_requester();
    let mut state = run(connection, &FakeLinkWatcher::new(Link::Present));
    reaches(&mut state, ConnectionState::Connected).await;

    let answer = logs.request().await;

    assert_eq!(answer, Err(LogsUnavailable::Rejected));
}
