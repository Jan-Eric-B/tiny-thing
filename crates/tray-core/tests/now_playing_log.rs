//! What plays is not for logs: the title and artist of Now Playing never end up
//! in a log line, at any level. Artwork is named by its hash only.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use test_support::capture_logs;
use tray_core::media::{NowPlaying, PlaybackState, log_change};

fn playing(title: &str, artist: &str) -> NowPlaying {
    NowPlaying {
        title: title.to_owned(),
        artist: artist.to_owned(),
        playback: PlaybackState::Playing,
        artwork: None,
        progress: None,
    }
}

#[test]
fn a_now_playing_log_holds_no_title_or_artist_at_any_level() {
    let logs = capture_logs("trace");

    log_change(&Some(playing("Teardrop", "Massive Attack")));
    log_change(&None);

    let text = logs.text();
    assert!(text.contains("Now Playing changed"), "it is logged: {text}");
    assert!(!text.contains("Teardrop"), "{text}");
    assert!(!text.contains("Massive Attack"), "{text}");
}

#[test]
fn a_now_playing_log_at_info_is_empty_and_so_holds_no_title() {
    let logs = capture_logs("info");

    log_change(&Some(playing("Teardrop", "Massive Attack")));

    assert_eq!(logs.text(), "");
}
