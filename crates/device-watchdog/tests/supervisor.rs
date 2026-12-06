//! What a program's supervisor passes on, and that being off is one thing.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_watchdog::{Notify, Supervisor};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct Recording(Mutex<Vec<&'static str>>);

impl Notify for Recording {
    fn ready(&self) {
        self.0.lock().unwrap().push("READY=1");
    }

    fn heartbeat(&self) {
        self.0.lock().unwrap().push("WATCHDOG=1");
    }
}

#[test]
fn a_supervisor_passes_ready_and_heartbeats_on() {
    let recording = Arc::new(Recording::default());
    let supervisor = Supervisor::new(recording.clone(), Some(Duration::from_secs(5)));

    supervisor.ready();
    supervisor.heartbeat();

    assert_eq!(*recording.0.lock().unwrap(), ["READY=1", "WATCHDOG=1"]);
    assert_eq!(supervisor.heartbeat_every(), Some(Duration::from_secs(5)));
}

/// Partly a smoke test: that nothing is sent cannot be seen from outside,
/// only that no heartbeat is due and nothing panics.
#[test]
fn no_supervisor_wants_no_heartbeat() {
    let supervisor = Supervisor::none();

    supervisor.ready();
    supervisor.heartbeat();

    assert_eq!(supervisor.heartbeat_every(), None);
}
