//! Seam 3 (Slint testing backend, mocked time): the Device app tells systemd
//! it has started at the first turn of its event loop, and that it is alive
//! from a timer of that loop (ticket 20). A recording notifier stands in for
//! systemd's socket.
//!
//! What the testing backend cannot show: a real hang. Its timers run only
//! when the test advances the mocked clock on this thread, so "the UI thread
//! is blocked" is shown as "the loop does not turn while real time passes".
//! That the heartbeat has no thread of its own is what that proves; the
//! `kill -STOP` hand check on the Device covers the real thing.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_app::supervision;
use device_watchdog::{Notify, Supervisor};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Told {
    Ready,
    Heartbeat,
}

#[derive(Default)]
struct Recording(Mutex<Vec<Told>>);

impl Recording {
    fn told(&self) -> Vec<Told> {
        self.0.lock().unwrap().clone()
    }

    fn heartbeats(&self) -> usize {
        self.told()
            .into_iter()
            .filter(|told| *told == Told::Heartbeat)
            .count()
    }
}

impl Notify for Recording {
    fn ready(&self) {
        self.0.lock().unwrap().push(Told::Ready);
    }

    fn heartbeat(&self) {
        self.0.lock().unwrap().push(Told::Heartbeat);
    }
}

fn supervised(every: Option<Duration>) -> (Arc<Recording>, supervision::Supervision) {
    device_app::fonts::install_repo_fonts().unwrap();
    i_slint_backend_testing::init_no_event_loop();
    let recording = Arc::new(Recording::default());
    let supervision = supervision::start(&Supervisor::new(recording.clone(), every));
    (recording, supervision)
}

/// One turn of the event loop: its timers run.
fn turn(after: Duration) {
    i_slint_backend_testing::mock_elapsed_time(after);
}

#[test]
fn ready_is_told_once_at_the_first_turn_of_the_event_loop() {
    let (recording, _supervision) = supervised(Some(EVERY));
    assert_eq!(recording.told(), [], "nothing before the loop turns");

    turn(Duration::from_millis(1));
    assert_eq!(recording.told(), [Told::Ready, Told::Heartbeat]);

    for _ in 0..4 {
        turn(EVERY);
    }
    let readies = recording
        .told()
        .into_iter()
        .filter(|told| *told == Told::Ready)
        .count();
    assert_eq!(readies, 1);
}

#[test]
fn a_heartbeat_is_told_every_interval_while_nothing_redraws() {
    let (recording, _supervision) = supervised(Some(EVERY));
    turn(Duration::from_millis(1));

    for beats in 2..=5 {
        turn(EVERY);
        assert_eq!(recording.heartbeats(), beats);
    }
}

#[test]
fn no_heartbeat_is_told_while_the_event_loop_does_not_turn() {
    let every = Duration::from_millis(20);
    let (recording, _supervision) = supervised(Some(every));
    turn(Duration::from_millis(1));
    let before = recording.heartbeats();

    std::thread::sleep(every * 5);
    assert_eq!(recording.heartbeats(), before, "a beat without the loop");

    turn(every);
    assert_eq!(recording.heartbeats(), before + 1);
}

#[test]
fn without_a_watchdog_only_ready_is_told() {
    let (recording, _supervision) = supervised(None);

    turn(Duration::from_millis(1));
    turn(Duration::from_secs(60));

    assert_eq!(recording.told(), [Told::Ready]);
}

#[test]
fn dropping_the_supervision_stops_the_heartbeat() {
    let (recording, supervision) = supervised(Some(EVERY));
    turn(Duration::from_millis(1));
    let before = recording.heartbeats();

    drop(supervision);
    turn(EVERY * 3);

    assert_eq!(recording.heartbeats(), before);
}
