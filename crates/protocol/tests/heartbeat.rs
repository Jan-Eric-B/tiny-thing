//! When a connection counts as dead: after [`SILENT_INTERVALS`] heartbeat
//! intervals in a row without a message from the peer, 3 seconds. A side
//! that was not running itself (the computer asleep) does not blame the
//! peer for its own pause. Runs on a paused clock, which moves only when
//! nothing else can run.

use protocol::{HEARTBEAT_INTERVAL, SILENT_INTERVALS, Silence, heartbeats};
use std::time::Duration;
use tokio::time::Instant;

#[tokio::test(start_paused = true)]
async fn a_connection_is_dead_after_3_s_without_a_message() {
    let start = Instant::now();
    let mut silence = Silence::new();

    silence.dead().await;

    assert_eq!(start.elapsed(), Duration::from_secs(3));
}

#[tokio::test(start_paused = true)]
async fn each_message_starts_the_silence_over() {
    let mut silence = Silence::new();
    tokio::time::advance(Duration::from_millis(2_900)).await;

    silence.heard();
    let heard_at = Instant::now();
    silence.dead().await;

    assert_eq!(heard_at.elapsed(), Duration::from_secs(3));
}

#[tokio::test(start_paused = true)]
async fn a_pause_of_this_side_counts_as_one_interval_of_silence() {
    let mut silence = Silence::new();
    // This side was not running for a minute (the computer slept); the
    // peer's heartbeats could not be read meanwhile.
    tokio::time::advance(Duration::from_secs(60)).await;
    let woke_at = Instant::now();

    silence.dead().await;

    assert_eq!(
        woke_at.elapsed(),
        HEARTBEAT_INTERVAL * (SILENT_INTERVALS - 1)
    );
}

#[tokio::test(start_paused = true)]
async fn waiting_for_the_silence_can_be_cancelled_without_losing_count() {
    let start = Instant::now();
    let mut silence = Silence::new();

    // A `select!` drops the wait whenever another branch wins.
    for _ in 0..5 {
        let _ = tokio::time::timeout(Duration::from_millis(500), silence.dead()).await;
    }
    silence.dead().await;

    assert_eq!(start.elapsed(), Duration::from_secs(3));
}

#[tokio::test(start_paused = true)]
async fn heartbeats_go_out_every_second() {
    let start = Instant::now();
    let mut heartbeats = heartbeats();

    for second in 1..=3 {
        heartbeats.tick().await;
        assert_eq!(start.elapsed(), Duration::from_secs(second));
    }
}

#[tokio::test(start_paused = true)]
async fn heartbeats_missed_while_asleep_are_not_made_up() {
    let mut heartbeats = heartbeats();
    tokio::time::advance(Duration::from_secs(60)).await;
    let woke_at = Instant::now();

    heartbeats.tick().await;
    heartbeats.tick().await;

    assert_eq!(woke_at.elapsed(), HEARTBEAT_INTERVAL);
}
