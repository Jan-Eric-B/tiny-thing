//! The Device daemon hands its logs (and the crash reports it kept) to the
//! Tray app when asked, and keeps sending heartbeats while it does.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_crash::CrashDir;
use device_daemon::RamLog;
use protocol::local::{AppMessage, DaemonMessage};
use protocol::{
    DeviceLogs, DeviceMessage, Handshake, LogsAssembler, LogsPart, MAX_LOGS_PART_TEXT,
    MessageReader, MessageWriter, NowPlaying, PlaybackState, SoftwareVersion, TrayMessage,
};
use std::net::SocketAddr;
use std::time::Duration;
use test_support::{
    PATIENCE, TempFolder, advance_and_settle, keep_clock_still, start_device_daemon_with_logs,
};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tracing_subscriber::layer::SubscriberExt;

struct TrayApp {
    reader: MessageReader<OwnedReadHalf, DeviceMessage>,
    writer: MessageWriter<OwnedWriteHalf, TrayMessage>,
}

impl TrayApp {
    async fn connect(tray_address: SocketAddr) -> Self {
        let (read, write) = TcpStream::connect(tray_address).await.unwrap().into_split();
        let mut reader = MessageReader::new(read);
        let mut writer = MessageWriter::new(write);
        Handshake::current(SoftwareVersion::new(0, 1, 0))
            .exchange(&mut reader, &mut writer)
            .await
            .unwrap();
        Self { reader, writer }
    }

    /// Reads the answer to a request for the logs, whatever comes with it,
    /// until its end, failing the test after [`PATIENCE`].
    async fn read_answer(&mut self) -> Answer {
        tokio::time::timeout(PATIENCE, async {
            let mut assembler = LogsAssembler::new();
            let (mut parts, mut heartbeats, mut biggest_part) = (0, 0, 0);
            loop {
                match self
                    .reader
                    .recv()
                    .await
                    .unwrap()
                    .expect("the connection closed")
                {
                    DeviceMessage::Heartbeat => heartbeats += 1,
                    DeviceMessage::Status(_) => {}
                    DeviceMessage::Logs(part) => {
                        parts += 1;
                        if let LogsPart::Text(text) = &part {
                            biggest_part = biggest_part.max(text.len());
                        }
                        if let Some(logs) = assembler.push(part).unwrap() {
                            return Answer {
                                logs,
                                parts,
                                heartbeats,
                                biggest_part,
                            };
                        }
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
        })
        .await
        .expect("the answer never ended")
    }

    async fn request_logs(&mut self) -> DeviceLogs {
        self.writer.send(&TrayMessage::RequestLogs).await.unwrap();
        self.read_answer().await.logs
    }
}

/// The answer to a request for the logs, and what came with it.
struct Answer {
    logs: DeviceLogs,
    /// How many parts it came in.
    parts: usize,
    /// How many heartbeats arrived among them.
    heartbeats: usize,
    /// The most bytes of text in one part.
    biggest_part: usize,
}

struct DeviceApp {
    reader: MessageReader<OwnedReadHalf, DaemonMessage>,
    writer: MessageWriter<OwnedWriteHalf, AppMessage>,
}

impl DeviceApp {
    async fn connect(app_address: SocketAddr) -> Self {
        let (read, write) = TcpStream::connect(app_address).await.unwrap().into_split();
        Self {
            reader: MessageReader::new(read),
            writer: MessageWriter::new(write),
        }
    }

    async fn wait_for_now_playing(&mut self) {
        tokio::time::timeout(PATIENCE, async {
            loop {
                let message = self.reader.recv().await.unwrap().unwrap();
                if matches!(message, DaemonMessage::NowPlaying(Some(_))) {
                    return;
                }
            }
        })
        .await
        .expect("the Device app never got Now Playing");
    }
}

fn song() -> NowPlaying {
    NowPlaying {
        title: "Teardrop".to_owned(),
        artist: "Massive Attack".to_owned(),
        playback: PlaybackState::Playing,
        artwork: None,
        progress: None,
    }
}

/// A ring filled past its 8 MiB, so it is full to the brim.
fn full_ring() -> RamLog {
    let ram = RamLog::new();
    for number in 0..10_000 {
        ram.push_app_line(&format!("number {number:06} {}", "x".repeat(1000)));
    }
    ram
}

#[tokio::test]
async fn a_request_for_logs_is_answered_with_the_daemons_lines_and_the_crash_reports() {
    let ram = RamLog::new();
    tracing::subscriber::with_default(tracing_subscriber::registry().with(ram.layer()), || {
        tracing::info!("the daemon started")
    });
    ram.push_app_line("2026-11-29T10:00:00Z  INFO device_app: drawing");
    let folder = TempFolder::new("daemon-logs");
    let crashes = CrashDir::new(folder.path());
    crashes.write("device-app", "it broke").unwrap();
    let daemon = start_device_daemon_with_logs(ram, Some(crashes)).await;
    let mut tray = TrayApp::connect(daemon.tray_address).await;

    let logs = tray.request_logs().await;

    assert!(logs.text.contains("the daemon started"), "{}", logs.text);
    assert!(
        logs.text
            .contains("[app] 2026-11-29T10:00:00Z  INFO device_app: drawing")
    );
    assert_eq!(logs.crash_reports.len(), 1);
    assert!(logs.crash_reports[0].name().ends_with("-device-app.txt"));
    assert_eq!(logs.crash_reports[0].text(), "it broke");
}

#[tokio::test]
async fn lines_the_device_app_sends_over_the_local_socket_are_in_the_logs() {
    let daemon = start_device_daemon_with_logs(RamLog::new(), None).await;
    let mut app = DeviceApp::connect(daemon.app_address).await;
    app.writer
        .send(&AppMessage::Log(
            "2026-11-29T10:00:00Z  WARN device_app: no dial".to_owned(),
        ))
        .await
        .unwrap();
    let mut tray = TrayApp::connect(daemon.tray_address).await;

    // The line may still be on its way to the daemon; ask until it shows.
    let found = tokio::time::timeout(PATIENCE, async {
        loop {
            let logs = tray.request_logs().await;
            if logs
                .text
                .contains("[app] 2026-11-29T10:00:00Z  WARN device_app: no dial")
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;

    assert!(
        found.is_ok(),
        "the Device app's line never reached the logs"
    );
}

#[tokio::test]
async fn a_device_without_a_crash_folder_sends_the_logs_alone() {
    let ram = RamLog::new();
    ram.push_app_line("hello");
    let daemon = start_device_daemon_with_logs(ram, None).await;
    let mut tray = TrayApp::connect(daemon.tray_address).await;

    let logs = tray.request_logs().await;

    assert!(logs.text.contains("hello"));
    assert!(logs.crash_reports.is_empty());
}

#[tokio::test]
async fn a_full_ring_is_answered_whole_in_small_parts() {
    let ram = full_ring();
    let expected = ram.text();
    assert!(expected.len() > 8 * 1024 * 1024 - 2048, "the ring is full");
    let daemon = start_device_daemon_with_logs(ram, None).await;
    let mut tray = TrayApp::connect(daemon.tray_address).await;
    tray.writer.send(&TrayMessage::RequestLogs).await.unwrap();

    let answer = tray.read_answer().await;

    assert!(answer.logs.text == expected, "every line, in order");
    assert!(answer.biggest_part <= MAX_LOGS_PART_TEXT);
    assert!(
        answer.parts >= 8 * 1024 * 1024 / MAX_LOGS_PART_TEXT,
        "{} parts",
        answer.parts
    );
}

#[tokio::test]
async fn a_second_request_after_the_answer_is_answered_again() {
    let ram = RamLog::new();
    ram.push_app_line("hello");
    let daemon = start_device_daemon_with_logs(ram.clone(), None).await;
    let mut tray = TrayApp::connect(daemon.tray_address).await;
    assert!(tray.request_logs().await.text.contains("hello"));
    ram.push_app_line("world");

    let second = tray.request_logs().await;

    assert!(second.text.contains("hello") && second.text.contains("world"));
}

#[tokio::test(start_paused = true)]
async fn a_big_answer_does_not_starve_the_heartbeats_or_the_rest_of_the_connection() {
    let still = keep_clock_still();
    let ram = full_ring();
    let expected = ram.text();
    let daemon = start_device_daemon_with_logs(ram, None).await;
    let mut device_app = DeviceApp::connect(daemon.app_address).await;
    let mut tray = TrayApp::connect(daemon.tray_address).await;

    // The Tray app asks and does not read, as one busy with something else:
    // the 8 MiB answer cannot all go out, and the Device daemon waits to write
    // it for longer than the dead rule (3 s). It must go on reading, so the
    // Tray app's heartbeats and its other messages still count.
    tray.writer.send(&TrayMessage::RequestLogs).await.unwrap();
    for second in 0..6 {
        advance_and_settle(Duration::from_secs(1)).await;
        tray.writer.send(&TrayMessage::Heartbeat).await.unwrap();
        if second == 3 {
            tray.writer
                .send(&TrayMessage::NowPlaying(Some(song())))
                .await
                .unwrap();
            device_app.wait_for_now_playing().await;
        }
    }

    // Now the Tray app reads: the logs arrive whole, and heartbeats go out
    // among the parts, not only after them: the one that fell due during the
    // stall goes out before the rest of the parts.
    let answer = tray.read_answer().await;
    assert!(answer.logs.text == expected);
    assert!(
        answer.heartbeats >= 1,
        "no heartbeat among {} parts",
        answer.parts
    );
    // The connection is alive afterwards.
    for _ in 0..3 {
        advance_and_settle(Duration::from_secs(1)).await;
        tray.writer.send(&TrayMessage::Heartbeat).await.unwrap();
        let heartbeat = tokio::time::timeout(PATIENCE, async {
            loop {
                let message = tray
                    .reader
                    .recv()
                    .await
                    .unwrap()
                    .expect("the connection closed");
                if message == DeviceMessage::Heartbeat {
                    return;
                }
            }
        })
        .await;
        assert!(heartbeat.is_ok(), "no heartbeat after the logs");
    }
    drop(still);
}
