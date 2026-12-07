//! Device updates over one session or update channel: the App update and the
//! OS update together, so the Tray app never sends both at once.
//!
//! An OS update goes first when both are due: the TinyThing OS decides which
//! Device apps can run (its Device daemon's local protocol), so a Device app
//! sent before it could be refused for its local protocol, or dropped by the
//! new OS, and an OS update is the only one that ends a protocol mismatch
//! (ADR-0009). But an OS update waits while something plays, and an App
//! update does not: while the OS update waits for something that plays, a
//! due App update goes ahead, and the OS update follows once that is over
//! and nothing plays. While nothing plays but only for a moment yet
//! ([`OS_UPDATE_QUIET`]), the App update waits too, so the OS goes first.

use crate::app_update::{AppRun, AppUpdates};
use crate::media::{NowPlaying, PlaybackState};
use crate::os_update::{OsRun, OsUpdates, Playback};
use protocol::{UpdatePart, UpdateStatus};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

/// How long nothing must have played before an OS update starts: some
/// players report nothing playing for a moment between two songs, and an OS
/// update ends in a reboot.
pub const OS_UPDATE_QUIET: Duration = Duration::from_secs(1);

/// The Device updates of one [`Connection`](crate::Connection): its App
/// updates and OS updates. Clones share both.
#[derive(Debug, Clone, Default)]
pub(crate) struct DeviceUpdates {
    pub(crate) app: AppUpdates,
    pub(crate) os: OsUpdates,
}

impl DeviceUpdates {
    /// The Device updates of one session or update channel, with Now Playing
    /// from `now_playing` for the OS update.
    pub(crate) fn run(&self, now_playing: watch::Receiver<Option<NowPlaying>>) -> UpdateRun {
        UpdateRun {
            app: self.app.run(),
            os: self.os.run(),
            playback: PlaybackGate::new(now_playing, Instant::now()),
            last: None,
        }
    }
}

/// The App update and the OS update over one session or update channel, one
/// at a time ([module docs](self)). The sending loop passes every status on
/// ([`status`](Self::status)), follows the playback
/// ([`playback_changed`](Self::playback_changed)) and takes the parts with
/// [`next_part`](Self::next_part) last, so its heartbeats go out between the
/// chunks.
#[derive(Debug)]
pub(crate) struct UpdateRun {
    app: AppRun,
    os: OsRun,
    playback: PlaybackGate,
    /// The latest status, decided on again when the playback changes.
    last: Option<UpdateStatus>,
}

impl UpdateRun {
    /// The Device daemon reports `status`.
    pub(crate) fn status(&mut self, status: &UpdateStatus) {
        self.last = Some(status.clone());
        self.decide();
    }

    /// Finishes once the playback has changed as the OS update sees it, and
    /// decides on the latest status again. Cancel-safe.
    pub(crate) async fn playback_changed(&mut self) {
        self.playback.changed().await;
        self.decide();
    }

    fn decide(&mut self) {
        let Some(status) = &self.last else {
            return;
        };
        let playback = self.playback.playback(Instant::now());
        self.os.hold(self.app.sending());
        self.os.status(status, playback);
        // Nothing plays, but only for a moment yet: the OS update is about
        // to go, and goes first.
        let os_about_to_go = self.os.waiting() && self.playback.settling(Instant::now());
        self.app.hold(self.os.sending() || os_about_to_go);
        self.app.status(status);
    }

    /// Whether a part waits to go out ([`next_part`](Self::next_part)).
    pub(crate) fn sending(&self) -> bool {
        self.os.sending() || self.app.sending()
    }

    /// The next part to send, while [`sending`](Self::sending); `None`
    /// otherwise.
    pub(crate) fn next_part(&mut self) -> Option<UpdatePart> {
        if self.os.sending() {
            self.os.next_part()
        } else {
            self.app.next_part()
        }
    }
}

/// Whether something plays, as the OS update sees it: nothing plays only
/// once nothing has played for [`OS_UPDATE_QUIET`], counted from when the
/// run started at the latest.
#[derive(Debug)]
struct PlaybackGate {
    now_playing: watch::Receiver<Option<NowPlaying>>,
    /// Since when nothing plays; `None` while something does.
    quiet_since: Option<Instant>,
    /// [`changed`](Self::changed) has finished for the end of the quiet time
    /// since `quiet_since`.
    quiet_told: bool,
    /// The source stopped: Now Playing changes no more.
    stopped: bool,
}

impl PlaybackGate {
    fn new(mut now_playing: watch::Receiver<Option<NowPlaying>>, now: Instant) -> Self {
        now_playing.borrow_and_update();
        let mut gate = Self {
            now_playing,
            quiet_since: None,
            quiet_told: false,
            stopped: false,
        };
        gate.note(now);
        gate
    }

    fn note(&mut self, now: Instant) {
        let playing = self
            .now_playing
            .borrow_and_update()
            .as_ref()
            .is_some_and(|current| current.playback == PlaybackState::Playing);
        if playing {
            self.quiet_since = None;
        } else if self.quiet_since.is_none() {
            self.quiet_since = Some(now);
            self.quiet_told = false;
        }
    }

    /// Whether nothing plays at `now`, but not yet for [`OS_UPDATE_QUIET`].
    fn settling(&self, now: Instant) -> bool {
        self.quiet_since
            .is_some_and(|since| now < since + OS_UPDATE_QUIET)
    }

    fn playback(&self, now: Instant) -> Playback {
        match self.quiet_since {
            Some(since) if now >= since + OS_UPDATE_QUIET => Playback::Quiet,
            _ => Playback::Playing,
        }
    }

    /// Finishes when Now Playing changed, or when the quiet time is up (at
    /// once if it is up and this has not finished for it yet, so a caller
    /// that dropped this future just then still learns of it).
    async fn changed(&mut self) {
        let quiet_at = self
            .quiet_since
            .filter(|_| !self.quiet_told)
            .map(|since| since + OS_UPDATE_QUIET);
        let quiet = async {
            match quiet_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        let stopped = self.stopped;
        tokio::select! {
            changed = self.now_playing.changed(), if !stopped => match changed {
                Ok(()) => self.note(Instant::now()),
                Err(_) => self.stopped = true,
            },
            () = quiet => self.quiet_told = true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now_playing(playback: PlaybackState) -> Option<NowPlaying> {
        Some(NowPlaying {
            title: "Song".to_owned(),
            artist: "Artist".to_owned(),
            playback,
            artwork: None,
            progress: None,
        })
    }

    #[test]
    fn nothing_plays_only_once_nothing_has_played_for_the_quiet_time() {
        let (source, receiver) = watch::channel(now_playing(PlaybackState::Playing));
        let start = Instant::now();
        let mut gate = PlaybackGate::new(receiver, start);
        assert_eq!(gate.playback(start), Playback::Playing);

        source.send_replace(now_playing(PlaybackState::Paused));
        gate.note(start);
        assert_eq!(gate.playback(start), Playback::Playing);
        assert_eq!(gate.playback(start + OS_UPDATE_QUIET), Playback::Quiet);

        source.send_replace(now_playing(PlaybackState::Playing));
        gate.note(start + OS_UPDATE_QUIET);
        assert_eq!(
            gate.playback(start + OS_UPDATE_QUIET * 3),
            Playback::Playing
        );
    }

    #[test]
    fn nothing_playing_from_the_start_counts_from_the_start() {
        let (_source, receiver) = watch::channel(None);
        let start = Instant::now();
        let gate = PlaybackGate::new(receiver, start);
        assert_eq!(gate.playback(start), Playback::Playing);
        assert_eq!(gate.playback(start + OS_UPDATE_QUIET), Playback::Quiet);
    }
}
