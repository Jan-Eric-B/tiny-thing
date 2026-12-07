//! Seam 1: App updates through the real Device daemon. A Device app that
//! differs from the one bundled in the Tray app gets it exactly once, in a
//! session and over the update channel after a protocol version mismatch
//! (ADR-0009); one that matches, or that failed before, gets nothing; and a
//! 13 MB Device app over a slow link leaves the session up.
//!
//! The Device daemon applies App updates in a temporary folder with a fake
//! systemd and scripted stand-in Device apps (`test-support`). Between it and
//! the Tray core sits a recorder that passes every message on and notes the
//! update parts; it can also make the two sides see different protocol
//! versions, and carry the Tray app's messages slowly.
//!
//! The clock is paused and kept still for the whole test (`keep_clock_still`),
//! so the trial's 30 seconds pass in steps ([`advance_until`]) and nothing
//! else moves it.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use app_package::Package;
use device_daemon::DEVICE_DAEMON_VERSION;
use protocol::{
    DeviceMessage, DeviceSettings, DeviceUpdateMessage, Handshake, MessageReader, MessageWriter,
    ProtocolVersion, RollbackReason, SoftwareVersion, TrayMessage, TrayUpdateMessage, UpdatePart,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fmt::Debug;
use std::net::SocketAddr;
use std::time::Duration;
use test_support::{
    AppUpdateDaemon, BUILTIN_APP, StandIn, advance_and_settle, keep_clock_still,
    start_device_daemon_with_app_updates,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tray_core::app_update::{AppUpdateProgress, BundledApp, UpdateFailure};
use tray_core::clock::FakeClock;
use tray_core::link::{FakeLinkWatcher, Link};
use tray_core::media::FakeMediaSource;
use tray_core::volume::FakeVolumeControl;
use tray_core::{Connection, ConnectionState, LinkReason};

const NEW: SoftwareVersion = SoftwareVersion::new(0, 3, 0);

/// A step of the paused clock while waiting.
const STEP: Duration = Duration::from_millis(250);

/// Longer than the trial (30 s healthy) and everything around it.
const LONGEST_WAIT: Duration = Duration::from_secs(90);

/// What the recorder saw.
#[derive(Debug)]
enum Seen {
    /// A Tray app connected.
    Connected,
    Part(UpdatePart),
}

/// How the recorder passes a connection on.
#[derive(Debug, Clone, Copy, Default)]
struct Passing {
    /// Each side sees the other at the next protocol version, so both go on
    /// over the update channel.
    mismatch: bool,
    /// Carries the Tray app's messages at this many bytes a second.
    bytes_per_second: Option<u64>,
}

/// A recorder between the Tray core and the Device daemon at `daemon`
/// ([module docs](self)). Returns the address the Tray core connects to and
/// what the recorder sees.
async fn recorder(
    daemon: SocketAddr,
    passing: Passing,
) -> (SocketAddr, mpsc::UnboundedReceiver<Seen>) {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let (seen, seen_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let (tray, _) = listener.accept().await.unwrap();
            let Ok(device) = TcpStream::connect(daemon).await else {
                continue;
            };
            let seen = seen.clone();
            tokio::spawn(async move {
                let (tray_read, tray_write) = tray.into_split();
                let (device_read, device_write) = device.into_split();
                tokio::select! {
                    () = tray_to_device(tray_read, device_write, passing, &seen) => {}
                    () = device_to_tray(device_read, tray_write, passing) => {}
                }
            });
        }
    });
    (address, seen_rx)
}

async fn tray_to_device(
    read: impl AsyncRead + Unpin,
    write: impl AsyncWrite + Unpin,
    passing: Passing,
    seen: &mpsc::UnboundedSender<Seen>,
) {
    let Some((reader, writer)) = pass_handshake(read, write, passing.mismatch).await else {
        return;
    };
    let _ = seen.send(Seen::Connected);
    let slow = |part: &UpdatePart| {
        let chunk = match part {
            UpdatePart::Chunk(chunk) => chunk.as_bytes().len() as u64,
            _ => 0,
        };
        passing
            .bytes_per_second
            .map(|rate| Duration::from_micros(chunk * 1_000_000 / rate))
    };
    let note = |part: &UpdatePart| {
        let _ = seen.send(Seen::Part(part.clone()));
        slow(part)
    };
    if passing.mismatch {
        pass_on(
            reader.retype(),
            writer.retype(),
            |message: &TrayUpdateMessage| match message {
                TrayUpdateMessage::Update(part) => note(part),
                TrayUpdateMessage::Heartbeat => None,
            },
        )
        .await;
    } else {
        pass_on(
            reader.retype(),
            writer.retype(),
            |message: &TrayMessage| match message {
                TrayMessage::Update(part) => note(part),
                _ => None,
            },
        )
        .await;
    }
}

async fn device_to_tray(
    read: impl AsyncRead + Unpin,
    write: impl AsyncWrite + Unpin,
    passing: Passing,
) {
    let Some((reader, writer)) = pass_handshake(read, write, passing.mismatch).await else {
        return;
    };
    if passing.mismatch {
        pass_on::<_, _, DeviceUpdateMessage>(reader.retype(), writer.retype(), |_| None).await;
    } else {
        pass_on::<_, _, DeviceMessage>(reader.retype(), writer.retype(), |_| None).await;
    }
}

type Frames<R, W> = (MessageReader<R, Handshake>, MessageWriter<W, Handshake>);

/// Passes the Handshake on, at the next protocol version for a `mismatch`.
async fn pass_handshake<R, W>(read: R, write: W, mismatch: bool) -> Option<Frames<R, W>>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut reader = MessageReader::<_, Handshake>::new(read);
    let mut writer = MessageWriter::<_, Handshake>::new(write);
    let mut handshake = reader.recv().await.ok()??;
    if mismatch {
        handshake.protocol_version = ProtocolVersion(handshake.protocol_version.0 + 1);
    }
    writer.send(&handshake).await.ok()?;
    Some((reader, writer))
}

/// Passes every message on, waiting after each as long as `wait` says.
async fn pass_on<R, W, M>(
    mut reader: MessageReader<R, M>,
    mut writer: MessageWriter<W, M>,
    wait: impl Fn(&M) -> Option<Duration>,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    M: DeserializeOwned + Serialize + Debug,
{
    while let Ok(Some(message)) = reader.recv().await {
        if let Some(duration) = wait(&message) {
            tokio::time::sleep(duration).await;
        }
        if writer.send(&message).await.is_err() {
            return;
        }
    }
}

/// A running Tray core connection that ends when this is dropped, so a test
/// that starts a second one does not leave two fighting over the Device daemon.
struct Running(tokio::task::JoinHandle<()>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A Tray core connection to `address` with `bundled`, running with a link
/// that is always there until the returned [`Running`] is dropped; returns its
/// state and App update progress.
fn run(
    address: SocketAddr,
    bundled: &Package,
) -> (
    watch::Receiver<ConnectionState>,
    watch::Receiver<AppUpdateProgress>,
    Running,
) {
    let connection = Connection::new(address, DeviceSettings::default())
        .with_device_app(BundledApp::new(bundled.clone()).unwrap());
    let state = connection.state();
    let progress = connection.app_update();
    let link = FakeLinkWatcher::new(Link::Present);
    let task = tokio::spawn(async move {
        connection
            .run(
                &link,
                &FakeMediaSource::new(),
                &FakeVolumeControl::default(),
                &FakeClock::default(),
            )
            .await;
    });
    (state, progress, Running(task))
}

/// Moves the paused clock on in [`STEP`]s until `done`, failing the test
/// after [`LONGEST_WAIT`] of the paused clock.
async fn advance_until(what: &str, mut done: impl FnMut() -> bool) {
    let mut waited = Duration::ZERO;
    while !done() {
        assert!(waited < LONGEST_WAIT, "expected {what}");
        advance_and_settle(STEP).await;
        waited += STEP;
    }
}

/// Everything the recorder has seen so far.
fn seen_so_far(seen: &mut mpsc::UnboundedReceiver<Seen>) -> Vec<Seen> {
    std::iter::from_fn(|| seen.try_recv().ok()).collect()
}

/// The App updates among `seen`: for each Begin, the payload up to its End
/// (`None` without an End).
fn updates(seen: &[Seen]) -> Vec<Option<Vec<u8>>> {
    let mut updates: Vec<Option<Vec<u8>>> = Vec::new();
    let mut open: Option<Vec<u8>> = None;
    for seen in seen {
        match seen {
            Seen::Part(UpdatePart::BeginApp(_)) => {
                if open.is_some() {
                    updates.push(None);
                }
                open = Some(Vec::new());
            }
            Seen::Part(UpdatePart::Chunk(chunk)) => {
                open.as_mut()
                    .expect("a chunk without a Begin")
                    .extend(chunk.as_bytes());
            }
            Seen::Part(UpdatePart::End) => updates.push(open.take()),
            Seen::Part(other) => panic!("unexpected {other:?}"),
            Seen::Connected => {}
        }
    }
    if open.is_some() {
        updates.push(None);
    }
    updates
}

fn connections(seen: &[Seen]) -> usize {
    seen.iter()
        .filter(|seen| matches!(seen, Seen::Connected))
        .count()
}

/// A Device daemon whose next Device app, `program` at [`NEW`], behaves as
/// `stand_in`, and the package of it.
async fn daemon_and_package(program: &[u8], stand_in: StandIn) -> (AppUpdateDaemon, Package) {
    let daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(program, NEW);
    daemon.supervisor().script(program, stand_in);
    (daemon, package)
}

fn is_done(progress: &watch::Receiver<AppUpdateProgress>) -> bool {
    *progress.borrow() == AppUpdateProgress::Done { version: NEW }
}

#[tokio::test(start_paused = true)]
async fn a_device_app_that_differs_gets_exactly_one_app_update() {
    let still = keep_clock_still();
    let (daemon, package) = daemon_and_package(b"new app", StandIn::Good(NEW)).await;
    let (address, mut seen) = recorder(daemon.tray_address(), Passing::default()).await;

    let (state, progress, _tray) = run(address, &package);
    advance_until("the App update done", || is_done(&progress)).await;
    // A while longer: nothing more goes out.
    for _ in 0..8 {
        advance_and_settle(STEP).await;
    }
    drop(still);

    let seen = seen_so_far(&mut seen);
    assert_eq!(updates(&seen), [Some(b"new app".to_vec())]);
    assert_eq!(connections(&seen), 1);
    assert_eq!(*state.borrow(), ConnectionState::Connected);
    assert_eq!(daemon.supervisor().restarts(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_device_app_that_matches_gets_none() {
    let still = keep_clock_still();
    let daemon = start_device_daemon_with_app_updates().await;
    let package = daemon.package(BUILTIN_APP, DEVICE_DAEMON_VERSION);
    let (address, mut seen) = recorder(daemon.tray_address(), Passing::default()).await;

    let (state, progress, _tray) = run(address, &package);
    advance_until("Connected", || {
        *state.borrow() == ConnectionState::Connected
    })
    .await;
    for _ in 0..8 {
        advance_and_settle(STEP).await;
    }
    drop(still);

    let seen = seen_so_far(&mut seen);
    assert!(updates(&seen).is_empty());
    assert_eq!(*progress.borrow(), AppUpdateProgress::Idle);
    assert_eq!(daemon.supervisor().restarts(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_reconnect_after_a_successful_app_update_sends_none() {
    let still = keep_clock_still();
    let (mut daemon, package) = daemon_and_package(b"new app", StandIn::Good(NEW)).await;
    let (address, mut seen) = recorder(daemon.tray_address(), Passing::default()).await;
    let (state, progress, _tray) = run(address, &package);
    advance_until("the App update done", || is_done(&progress)).await;
    assert_eq!(updates(&seen_so_far(&mut seen)).len(), 1);

    // The Device daemon restarts: the session ends, and the Tray core
    // connects again.
    daemon.restart().await;
    let mut reconnected = false;
    advance_until("a new connection", || {
        reconnected |= connections(&seen_so_far(&mut seen)) > 0;
        reconnected && *state.borrow() == ConnectionState::Connected
    })
    .await;
    for _ in 0..8 {
        advance_and_settle(STEP).await;
    }
    drop(still);

    assert!(updates(&seen_so_far(&mut seen)).is_empty());
    assert!(is_done(&progress), "{:?}", *progress.borrow());
}

#[tokio::test(start_paused = true)]
async fn a_device_app_that_failed_before_is_not_sent_again_and_shows_failed() {
    let still = keep_clock_still();
    let (daemon, package) = daemon_and_package(b"crashing app", StandIn::CrashesOnStart(NEW)).await;
    let failed = AppUpdateProgress::Failed {
        version: NEW,
        kept: Some(DEVICE_DAEMON_VERSION),
        reason: UpdateFailure::RolledBack(RollbackReason::Crashed),
    };
    let (address, mut seen) = recorder(daemon.tray_address(), Passing::default()).await;
    let (_state, progress, first_tray) = run(address, &package);
    advance_until("the App update rolled back", || {
        *progress.borrow() == failed
    })
    .await;
    assert_eq!(updates(&seen_so_far(&mut seen)).len(), 1);

    // Another Tray app with the same package (the Tray app started again);
    // the first one is gone.
    drop(first_tray);
    let (address, mut seen) = recorder(daemon.tray_address(), Passing::default()).await;
    let (state, progress, _tray) = run(address, &package);
    advance_until("Connected", || {
        *state.borrow() == ConnectionState::Connected
    })
    .await;
    advance_until("the failure shown", || *progress.borrow() == failed).await;
    for _ in 0..8 {
        advance_and_settle(STEP).await;
    }
    drop(still);

    assert!(updates(&seen_so_far(&mut seen)).is_empty());
    assert_eq!(*progress.borrow(), failed);
}

/// Every dev build has the version 0.1.0: a build that crashed must not stop
/// another build of the same version, which the hash tells apart.
#[tokio::test(start_paused = true)]
async fn a_build_that_crashed_does_not_stop_another_build_of_the_same_version() {
    let still = keep_clock_still();
    let (daemon, crashing) =
        daemon_and_package(b"crashing app", StandIn::CrashesOnStart(NEW)).await;
    let (address, mut seen) = recorder(daemon.tray_address(), Passing::default()).await;
    let (_state, progress, first_tray) = run(address, &crashing);
    advance_until("the App update rolled back", || {
        matches!(*progress.borrow(), AppUpdateProgress::Failed { .. })
    })
    .await;
    assert_eq!(updates(&seen_so_far(&mut seen)).len(), 1);

    // The developer fixes the Device app and starts the Tray app again: the
    // same version, another build.
    drop(first_tray);
    let fixed = daemon.package(b"fixed app", NEW);
    daemon.supervisor().script(b"fixed app", StandIn::Good(NEW));
    let (address, mut seen) = recorder(daemon.tray_address(), Passing::default()).await;
    let (_state, progress, _tray) = run(address, &fixed);
    advance_until("the fixed build installed", || is_done(&progress)).await;
    for _ in 0..8 {
        advance_and_settle(STEP).await;
    }
    drop(still);

    assert_eq!(
        updates(&seen_so_far(&mut seen)),
        [Some(b"fixed app".to_vec())]
    );
    assert!(is_done(&progress), "{:?}", *progress.borrow());
}

#[tokio::test(start_paused = true)]
async fn after_a_protocol_version_mismatch_the_update_channel_delivers_the_app_update() {
    let still = keep_clock_still();
    let (daemon, package) = daemon_and_package(b"new app", StandIn::Good(NEW)).await;
    let passing = Passing {
        mismatch: true,
        ..Passing::default()
    };
    let (address, mut seen) = recorder(daemon.tray_address(), passing).await;

    let (state, progress, _tray) = run(address, &package);
    advance_until("the App update done", || is_done(&progress)).await;
    for _ in 0..8 {
        advance_and_settle(STEP).await;
    }
    drop(still);

    let seen = seen_so_far(&mut seen);
    assert_eq!(updates(&seen), [Some(b"new app".to_vec())]);
    assert_eq!(connections(&seen), 1, "the update channel stayed open");
    assert!(
        matches!(
            *state.borrow(),
            ConnectionState::Link(LinkReason::UpdateChannel { .. })
        ),
        "{:?}",
        *state.borrow()
    );
}

#[tokio::test(start_paused = true)]
async fn the_session_stays_up_through_a_13_mb_app_update_over_a_link_slower_than_the_silence_rule()
{
    let still = keep_clock_still();
    // 2.5 MB a second: 13 MB take about 5 seconds, longer than the 3 seconds
    // of silence that end a session on either side.
    let program: Vec<u8> = (0..13_000_000_u32).map(|i| (i % 251) as u8).collect();
    let (daemon, package) = daemon_and_package(&program, StandIn::Good(NEW)).await;
    let passing = Passing {
        bytes_per_second: Some(2_500_000),
        ..Passing::default()
    };
    let (address, mut seen) = recorder(daemon.tray_address(), passing).await;
    let (mut state, progress, _tray) = run(address, &package);
    advance_until("Connected", || {
        *state.borrow() == ConnectionState::Connected
    })
    .await;
    state.borrow_and_update();

    let started = tokio::time::Instant::now();
    let mut all_seen = Vec::new();
    advance_until("the whole package sent", || {
        all_seen.extend(seen_so_far(&mut seen));
        all_seen
            .iter()
            .any(|seen| matches!(seen, Seen::Part(UpdatePart::End)))
    })
    .await;
    let taken = started.elapsed();
    advance_until("the App update done", || is_done(&progress)).await;
    drop(still);

    assert!(
        taken > Duration::from_secs(3),
        "the link was slow enough to matter: {taken:?}"
    );
    assert!(
        updates(&all_seen) == [Some(program)],
        "one App update with every byte"
    );
    assert!(
        !state.has_changed().unwrap(),
        "the session stayed up: {:?}",
        *state.borrow()
    );
    assert_eq!(connections(&all_seen), 1);
}
