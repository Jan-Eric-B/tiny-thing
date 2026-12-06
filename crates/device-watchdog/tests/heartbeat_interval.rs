//! How often systemd's watchdog wants to hear from a program: half of
//! `WatchdogSec=`, which systemd passes on as `$WATCHDOG_USEC`.

use device_watchdog::heartbeat_interval_from_env;
use std::time::Duration;

const OWN_PID: u32 = 4242;

#[test]
fn without_a_watchdog_no_heartbeat_is_due() {
    assert_eq!(heartbeat_interval_from_env(None, None, OWN_PID), None);
}

#[test]
fn a_heartbeat_is_due_at_half_the_timeout() {
    // WatchdogSec=10s arrives as 10_000_000 microseconds.
    assert_eq!(
        heartbeat_interval_from_env(Some("10000000"), None, OWN_PID),
        Some(Duration::from_secs(5))
    );
}

#[test]
fn a_watchdog_meant_for_this_process_counts() {
    assert_eq!(
        heartbeat_interval_from_env(Some("10000000"), Some("4242"), OWN_PID),
        Some(Duration::from_secs(5))
    );
}

#[test]
fn a_watchdog_meant_for_another_process_is_not_ours() {
    // The variable was inherited by a child of the service.
    assert_eq!(
        heartbeat_interval_from_env(Some("10000000"), Some("1"), OWN_PID),
        None
    );
}

#[test]
fn a_timeout_that_is_zero_or_not_a_number_is_no_watchdog() {
    assert_eq!(heartbeat_interval_from_env(Some("0"), None, OWN_PID), None);
    assert_eq!(
        heartbeat_interval_from_env(Some("soon"), None, OWN_PID),
        None
    );
    assert_eq!(
        heartbeat_interval_from_env(Some("10000000"), Some("me"), OWN_PID),
        None
    );
}
