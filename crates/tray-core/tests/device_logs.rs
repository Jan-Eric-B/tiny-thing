//! Seam 1: the Device's logs over a slow link. The Device sends up to 8 MiB for
//! Save diagnostics; in one message that would keep the Tray core from hearing
//! anything for as long as the link takes, and its silence rule (3 seconds)
//! would end the session. The Device sends them in parts, so the session goes
//! on, through the real Session and its Silence.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_daemon::RamLog;
use protocol::DeviceSettings;
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::time::Duration;
use test_support::{PATIENCE, advance_and_settle, keep_clock_still, start_device_daemon_with_logs};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior};
use tray_core::clock::FakeClock;
use tray_core::link::{FakeLinkWatcher, Link};
use tray_core::media::FakeMediaSource;
use tray_core::volume::FakeVolumeControl;
use tray_core::{Connection, ConnectionState};

/// How much the slow link carries to the Tray app in each of its ticks.
const BYTES_PER_TICK: usize = 256 * 1024;

/// How often the slow link carries something: 2.5 MB a second, so 8 MiB take
/// 3.2 seconds, longer than the 3 seconds of silence that end a session.
const TICK: Duration = Duration::from_millis(100);

/// A link between the Tray app and the Device daemon at `device` that carries
/// [`BYTES_PER_TICK`] per [`TICK`] towards the Tray app (the other way it is
/// quick). Returns the address the Tray app connects to.
async fn slow_link(device: SocketAddr) -> SocketAddr {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (tray, _) = listener.accept().await.unwrap();
        let daemon = TcpStream::connect(device).await.unwrap();
        let (mut tray_read, mut tray_write) = tray.into_split();
        let (mut daemon_read, mut daemon_write) = daemon.into_split();
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut tray_read, &mut daemon_write).await;
        });
        // What the Device daemon sent, as fast as it likes, waits here.
        let (queued, mut arrivals) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            let mut buffer = vec![0; 64 * 1024];
            while let Ok(read) = daemon_read.read(&mut buffer).await {
                if read == 0 || queued.send(buffer[..read].to_vec()).is_err() {
                    break;
                }
            }
        });
        let mut ticks = tokio::time::interval_at(Instant::now() + TICK, TICK);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut pending: VecDeque<u8> = VecDeque::new();
        loop {
            ticks.tick().await;
            while let Ok(chunk) = arrivals.try_recv() {
                pending.extend(chunk);
            }
            let carried: Vec<u8> = pending.drain(..pending.len().min(BYTES_PER_TICK)).collect();
            if tray_write.write_all(&carried).await.is_err() {
                return;
            }
        }
    });
    address
}

/// A full 8 MiB ring.
fn full_ring() -> RamLog {
    let ram = RamLog::new();
    for number in 0..10_000 {
        ram.push_app_line(&format!("number {number:06} {}", "x".repeat(1000)));
    }
    ram
}

#[tokio::test(start_paused = true)]
async fn the_session_lives_through_a_full_answer_over_a_link_slower_than_the_silence_rule() {
    let still = keep_clock_still();
    let ram = full_ring();
    let expected = ram.text();
    let daemon = start_device_daemon_with_logs(ram, None).await;
    let tray_address = slow_link(daemon.tray_address).await;
    let connection = Connection::new(tray_address, DeviceSettings::default());
    let logs = connection.log_requester();
    let mut state = connection.state();
    let link = FakeLinkWatcher::new(Link::Present);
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
    // The Handshake crosses the slow link too, so the clock has to move.
    let connecting = Instant::now();
    while *state.borrow() != ConnectionState::Connected {
        advance_and_settle(TICK).await;
        assert!(
            connecting.elapsed() < Duration::from_secs(10),
            "never Connected"
        );
    }
    state.borrow_and_update();
    let answer = tokio::spawn(async move { logs.request().await });

    // The answer takes about 3.2 s of the slow link's time, 3 s being what the
    // silence rule allows without a message.
    let started = Instant::now();
    while !answer.is_finished() {
        advance_and_settle(TICK).await;
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the answer never came"
        );
    }
    let taken = started.elapsed();
    drop(still);

    let logs = answer.await.unwrap().expect("the logs");
    assert!(logs.text == expected, "every line, in order");
    assert!(
        taken > Duration::from_secs(3),
        "the link was slow enough to matter: {taken:?}"
    );
    assert!(
        !state.has_changed().unwrap(),
        "the session stayed up: {:?}",
        *state.borrow()
    );
    assert_eq!(*state.borrow(), ConnectionState::Connected);
}

#[tokio::test]
async fn two_requests_at_once_get_the_same_answer() {
    let ram = RamLog::new();
    ram.push_app_line("hello");
    let daemon = start_device_daemon_with_logs(ram, None).await;
    let connection = Connection::new(daemon.tray_address, DeviceSettings::default());
    let logs = connection.log_requester();
    let mut state = connection.state();
    let link = FakeLinkWatcher::new(Link::Present);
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
    tokio::time::timeout(
        PATIENCE,
        state.wait_for(|state| *state == ConnectionState::Connected),
    )
    .await
    .unwrap()
    .unwrap();

    let (first, second) = tokio::join!(logs.request(), logs.request());

    assert!(first.unwrap().text.contains("hello"));
    assert!(second.unwrap().text.contains("hello"));
}
