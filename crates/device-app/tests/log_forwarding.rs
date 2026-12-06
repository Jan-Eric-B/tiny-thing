//! The Device app keeps no logs of its own: it sends every log line to the
//! Device daemon over the local socket, which keeps them in RAM. Sending is
//! bounded and lossy, so logging never waits for the socket.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_app::daemon_link;
use device_app::log_forwarding::{self, LOG_QUEUE};
use protocol::local::{AppMessage, MAX_APP_LOG_LINE};
use protocol::{Backlight, InputAction, MessageReader};
use std::net::SocketAddr;
use std::ops::ControlFlow;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tracing_subscriber::layer::SubscriberExt;

const PATIENCE: Duration = Duration::from_secs(5);

/// Runs `logging` with what this thread logs going to the returned queue.
fn logging_into_a_queue(logging: impl FnOnce()) -> mpsc::Receiver<String> {
    let (layer, lines) = log_forwarding::layer();
    tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), logging);
    lines
}

#[test]
fn a_log_event_becomes_one_line_without_a_line_end() {
    let mut lines = logging_into_a_queue(|| tracing::warn!(dial = 3, "the dial is stuck"));

    let line = lines.try_recv().unwrap();

    assert!(line.contains("WARN"), "{line}");
    assert!(line.contains("the dial is stuck"), "{line}");
    assert!(line.contains("dial=3"), "{line}");
    assert!(!line.contains('\n') && !line.contains('\u{1b}'), "{line:?}");
    assert!(lines.try_recv().is_err(), "one event, one line");
}

#[test]
fn the_protocols_own_debug_lines_are_not_sent_or_every_line_sent_would_make_another() {
    let mut lines = logging_into_a_queue(|| {
        tracing::debug!(target: "protocol", "sent Log(\"a line\")");
        tracing::info!("a real line");
    });

    let line = lines.try_recv().unwrap();

    assert!(line.contains("a real line"), "{line}");
    assert!(lines.try_recv().is_err());
}

#[test]
fn a_line_longer_than_the_limit_is_cut() {
    let mut lines = logging_into_a_queue(|| tracing::info!("{}", "z".repeat(MAX_APP_LOG_LINE * 3)));

    let line = lines.try_recv().unwrap();

    assert!(line.len() <= MAX_APP_LOG_LINE, "{} bytes", line.len());
}

#[test]
fn a_cut_never_splits_a_character() {
    let mut lines =
        logging_into_a_queue(|| tracing::info!("{}", "\u{1F3B5}".repeat(MAX_APP_LOG_LINE)));

    let line = lines.try_recv().unwrap();

    assert!(line.len() <= MAX_APP_LOG_LINE);
    assert!(line.ends_with('\u{1F3B5}'));
}

#[test]
fn logging_never_waits_for_a_slow_socket_and_drops_what_does_not_fit() {
    // Nobody reads the queue: it fills up, and logging goes on.
    let mut lines = logging_into_a_queue(|| {
        for number in 0..LOG_QUEUE * 4 {
            tracing::info!("line {number}");
        }
    });

    let mut kept = 0;
    while lines.try_recv().is_ok() {
        kept += 1;
    }
    assert_eq!(kept, LOG_QUEUE, "the queue is bounded");
}

#[tokio::test]
async fn lines_logged_before_the_connection_reach_the_device_daemon_once_it_is_there() {
    let lines = logging_into_a_queue(|| tracing::info!("started before the socket"));
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let (_actions, pending_actions) = mpsc::channel::<InputAction>(1);
    tokio::spawn(daemon_link::run_with_logs(
        listener.local_addr().unwrap(),
        pending_actions,
        watch::channel(Backlight::default()).1,
        lines,
        watch::channel(false).1,
        |_| ControlFlow::Continue(()),
    ));
    let (stream, _) = listener.accept().await.unwrap();
    let (read, _write) = stream.into_split();
    let mut reader = MessageReader::<_, AppMessage>::new(read);

    let line = tokio::time::timeout(PATIENCE, async {
        loop {
            if let AppMessage::Log(line) = reader.recv().await.unwrap().unwrap() {
                return line;
            }
        }
    })
    .await
    .expect("no log line reached the Device daemon");

    assert!(line.contains("started before the socket"), "{line}");
}
