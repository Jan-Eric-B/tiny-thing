//! The Device daemon tells systemd it serves and then, while its own loop
//! runs, that it is alive (ticket 20), so that systemd (`WatchdogSec=`) kills
//! and restarts a Device daemon that hangs instead of crashing. The fake
//! notifier stands in for systemd's socket; `device-watchdog` has its own
//! tests for the datagrams.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_daemon::{BacklightOutput, DaemonConfig, DeviceDaemon, RamLog};
use device_watchdog::{Notify, Supervisor};
use protocol::Backlight;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::time::Instant;
use tracing_subscriber::layer::SubscriberExt;

const LOOPBACK_ANY_PORT: ([u8; 4], u16) = ([127, 0, 0, 1], 0);

/// What the fake systemd was told, and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Told {
    Ready,
    Heartbeat,
}

#[derive(Default)]
struct RecordingNotify {
    told: Mutex<Vec<(Told, Instant)>>,
}

impl RecordingNotify {
    fn told(&self) -> Vec<(Told, Instant)> {
        self.told.lock().unwrap().clone()
    }

    fn heartbeats(&self) -> Vec<Instant> {
        self.told()
            .into_iter()
            .filter(|(told, _)| *told == Told::Heartbeat)
            .map(|(_, at)| at)
            .collect()
    }
}

impl Notify for RecordingNotify {
    fn ready(&self) {
        self.told
            .lock()
            .unwrap()
            .push((Told::Ready, Instant::now()));
    }

    fn heartbeat(&self) {
        self.told
            .lock()
            .unwrap()
            .push((Told::Heartbeat, Instant::now()));
    }
}

fn config() -> DaemonConfig {
    DaemonConfig {
        tray_address: SocketAddr::from(LOOPBACK_ANY_PORT),
        tray_interface: None,
        app_address: SocketAddr::from(LOOPBACK_ANY_PORT),
    }
}

#[tokio::test(start_paused = true)]
async fn the_device_daemon_tells_systemd_it_serves() {
    let notify = Arc::new(RecordingNotify::default());
    let daemon = DeviceDaemon::bind(&config())
        .await
        .unwrap()
        .with_supervisor(Supervisor::new(notify.clone(), None));

    let running = tokio::spawn(daemon.run());
    tokio::time::sleep(Duration::from_secs(60)).await;
    running.abort();

    // Without a WatchdogSec= there is no heartbeat, only READY=1.
    let told: Vec<Told> = notify.told().into_iter().map(|(told, _)| told).collect();
    assert_eq!(told, [Told::Ready]);
}

#[tokio::test(start_paused = true)]
async fn the_device_daemon_sends_a_heartbeat_every_interval_while_it_runs() {
    let notify = Arc::new(RecordingNotify::default());
    let every = Duration::from_secs(5);
    let daemon = DeviceDaemon::bind(&config())
        .await
        .unwrap()
        .with_supervisor(Supervisor::new(notify.clone(), Some(every)));

    let running = tokio::spawn(daemon.run());
    tokio::time::sleep(Duration::from_secs(21)).await;
    running.abort();

    let heartbeats = notify.heartbeats();
    assert!(
        heartbeats.len() >= 4,
        "only {} heartbeats",
        heartbeats.len()
    );
    for pair in heartbeats.windows(2) {
        assert!(
            pair[1] - pair[0] <= every,
            "{:?} between two heartbeats",
            pair[1] - pair[0]
        );
    }
    // Ready comes before the first heartbeat.
    assert_eq!(notify.told()[0].0, Told::Ready);
}

/// A backlight that, once armed, hangs inside `set` until released: a write
/// to sysfs that never returns.
struct HangingBacklight {
    armed: AtomicBool,
    hanging: Mutex<mpsc::Sender<()>>,
    release: Mutex<mpsc::Receiver<()>>,
}

impl BacklightOutput for HangingBacklight {
    fn set(&self, _backlight: Backlight) {
        if self.armed.load(Ordering::SeqCst) {
            self.hanging.lock().unwrap().send(()).unwrap();
            let _ = self.release.lock().unwrap().recv();
        }
    }
}

/// The Device daemon runs on one thread ([`device_daemon::runtime`], what
/// `main` uses), so a loop stuck anywhere on it silences the heartbeat: it
/// comes from the loop that does the work, not from a thread of its own.
/// Real time here, because a stuck thread cannot be shown with a paused
/// clock.
#[test]
fn the_device_daemon_sends_no_heartbeat_while_its_loop_is_stuck() {
    let every = Duration::from_millis(50);
    let (beats_sent, beats) = mpsc::channel::<()>();
    let (hanging_sent, hanging) = mpsc::channel::<()>();
    let (release, released) = mpsc::channel::<()>();
    let (address_sent, address) = mpsc::channel::<SocketAddr>();
    let backlight = Arc::new(HangingBacklight {
        armed: AtomicBool::new(false),
        hanging: Mutex::new(hanging_sent),
        release: Mutex::new(released),
    });

    struct Beats(Mutex<mpsc::Sender<()>>);
    impl Notify for Beats {
        fn ready(&self) {}
        fn heartbeat(&self) {
            let _ = self.0.lock().unwrap().send(());
        }
    }
    let supervisor = Supervisor::new(Arc::new(Beats(Mutex::new(beats_sent))), Some(every));

    let output: Arc<dyn BacklightOutput> = backlight.clone();
    std::thread::spawn(move || {
        device_daemon::runtime().unwrap().block_on(async {
            let daemon = DeviceDaemon::bind_with(&config(), output)
                .await
                .unwrap()
                .with_supervisor(supervisor);
            address_sent.send(daemon.app_address().unwrap()).unwrap();
            daemon.run().await;
        });
    });
    let app_address = address.recv_timeout(Duration::from_secs(5)).unwrap();

    // It beats while it works.
    for _ in 0..3 {
        beats.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    // A Device app link that ends makes the daemon set the backlight, which
    // now hangs.
    backlight.armed.store(true, Ordering::SeqCst);
    drop(TcpStream::connect(app_address).unwrap());
    hanging.recv_timeout(Duration::from_secs(5)).unwrap();
    while beats.try_recv().is_ok() {}
    std::thread::sleep(every * 8);
    assert!(
        beats.try_recv().is_err(),
        "a heartbeat came while the loop was stuck"
    );

    // Once the loop runs again, so does the heartbeat.
    release.send(()).unwrap();
    beats.recv_timeout(Duration::from_secs(5)).unwrap();
}

/// A Device app the watchdog kills leaves no Crash report, so the Device
/// log, which Diagnostics carries, must show its link ending, and after how
/// long.
#[tokio::test]
async fn a_device_app_link_that_ends_leaves_a_warning_with_how_long_it_lived() {
    let ram = RamLog::new();
    let _logging =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(ram.layer()));
    let daemon = DeviceDaemon::bind(&config()).await.unwrap();
    let app_address = daemon.app_address().unwrap();
    let running = tokio::spawn(daemon.run());

    let mut app = tokio::net::TcpStream::connect(app_address).await.unwrap();
    // Once the Device daemon has sent something, the link is up.
    let mut first = [0_u8; 1];
    app.read_exact(&mut first).await.unwrap();
    drop(app);

    let line = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(line) = ram
                .text()
                .lines()
                .find(|line| line.contains("Device app link ended"))
            {
                return line.to_owned();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("no line about the Device app link ending");
    running.abort();

    assert!(line.contains("WARN"), "{line}");
    assert!(line.contains("lived_ms="), "{line}");
}
