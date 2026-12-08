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
use crate::connection::RETRY_DELAY;
use crate::delivery::{Answer, Delivery, Next, Sent, Transfer};
use crate::media::{NowPlaying, PlaybackState};
use crate::os_update::{OsRun, OsUpdates, Playback};
use protocol::{Percent, UpdatePart, UpdateStatus};
use std::fmt;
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
            current: None,
            sent: Sents::default(),
            busy: None,
            last: None,
        }
    }
}

/// The two kinds of Device update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Os,
    App,
}

/// What one kind of Device update decided on a status.
#[derive(Debug)]
pub(crate) enum Decision {
    /// Send this package now.
    Start(Transfer),
    /// Its package is due, but waits: for nothing to play, or for the
    /// package of the other kind.
    Due,
    /// Nothing to send now.
    Nothing,
}

/// One kind of Device update over one session or update channel, as an
/// [`UpdateRun`] drives it: what it decides on a status, and the progress it
/// shows. The sending itself is the run's.
pub(crate) trait KindRun: fmt::Debug {
    /// Decides on the Device's `status`, with `playback` on the computer,
    /// what this connection has `sent` of the package before, and whether a
    /// package `may_start` now; shows the progress. Starts only a package
    /// that may start.
    fn decide(
        &self,
        status: &UpdateStatus,
        playback: Playback,
        sent: Sent,
        may_start: bool,
    ) -> Decision;

    /// How `status`, which answers the Begin of this kind's package (or is
    /// later than that answer), bears on the sending of it.
    fn answer(&self, status: &UpdateStatus) -> Answer;

    /// `percent` of the payload has gone out.
    fn show_sending(&self, percent: Percent);

    /// The End has gone out.
    fn show_sent(&self);

    /// The package cannot be read: it is offered no more while the Tray app
    /// runs.
    fn withdraw(&self);
}

/// What this connection has sent of each kind's package, besides the one
/// going out.
#[derive(Debug, Default)]
struct Sents {
    os: Sent,
    app: Sent,
}

impl Sents {
    fn of(&self, kind: Kind) -> Sent {
        match kind {
            Kind::Os => self.os,
            Kind::App => self.app,
        }
    }

    fn set(&mut self, kind: Kind, sent: Sent) {
        match kind {
            Kind::Os => self.os = sent,
            Kind::App => self.app = sent,
        }
    }
}

/// The App update and the OS update over one session or update channel, one
/// package at a time ([module docs](self)). The sending loop passes every
/// status on ([`status`](Self::status)), follows the playback and the retry
/// time ([`changed`](Self::changed)) and takes the parts with
/// [`next_part`](Self::next_part) last, so its heartbeats go out between the
/// chunks.
///
/// A package holds the one transfer slot from its Begin until its End is
/// out and a status has answered its Begin: before that answer the Device
/// may still take it in (and then install it), so the other kind does not
/// start. A Device that answers a Begin as busy gets it again after
/// [`RETRY_DELAY`]; meanwhile nothing starts, and the progress of that kind
/// stays as it was.
#[derive(Debug)]
pub(crate) struct UpdateRun {
    app: AppRun,
    os: OsRun,
    playback: PlaybackGate,
    /// The package going out, and its kind.
    current: Option<(Kind, Delivery)>,
    sent: Sents,
    /// A Begin of this kind found the Device busy: nothing starts before
    /// the instant.
    busy: Option<(Kind, Instant)>,
    /// The latest status, decided on again when the playback changes or the
    /// retry time is up.
    last: Option<UpdateStatus>,
}

impl UpdateRun {
    /// The Device daemon reports `status`.
    pub(crate) fn status(&mut self, status: &UpdateStatus) {
        self.last = Some(status.clone());
        self.decide();
    }

    /// Finishes once the playback has changed as the OS update sees it, or
    /// the retry time after a busy Device is up, and decides on the latest
    /// status again. Cancel-safe.
    pub(crate) async fn changed(&mut self) {
        let retry_at = self.busy.map(|(_, at)| at);
        let retry = async {
            match retry_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = self.playback.changed() => {}
            () = retry => {}
        }
        self.decide();
    }

    fn kind(&self, kind: Kind) -> &dyn KindRun {
        match kind {
            Kind::Os => &self.os,
            Kind::App => &self.app,
        }
    }

    fn decide(&mut self) {
        let Some(status) = self.last.take() else {
            return;
        };
        let now = Instant::now();
        self.follow(&status, now);
        if self.busy.is_some_and(|(_, at)| at <= now) {
            self.busy = None;
        }
        let playback = self.playback.playback(now);
        let mut may_start = self.current.is_none() && self.busy.is_none();
        // The OS first: it decides which Device apps can run.
        for kind in [Kind::Os, Kind::App] {
            // While its parts go out, the progress is the sending's; once its
            // End is out, the status shows how it goes. After a busy Device,
            // the progress stays as it was until the retry.
            let (held, sent) = match &self.current {
                Some((going, delivery)) if *going == kind => (delivery.sending(), Sent::Yes),
                _ => (
                    self.busy.is_some_and(|(busy, _)| busy == kind),
                    self.sent.of(kind),
                ),
            };
            if held {
                continue;
            }
            match self.kind(kind).decide(&status, playback, sent, may_start) {
                Decision::Start(transfer) => {
                    self.current = Some((kind, Delivery::new(transfer, status.begins)));
                    may_start = false;
                }
                // Nothing plays, but only for a moment yet: the OS update is
                // about to go, and goes first.
                Decision::Due if self.playback.settling(now) => may_start = false,
                Decision::Due | Decision::Nothing => {}
            }
        }
        self.last = Some(status);
    }

    /// Follows the package going out on `status`: once a status answers
    /// its Begin, a refusal ends it, a busy Device frees the slot until
    /// [`RETRY_DELAY`] from `now`, and otherwise the slot frees once the End
    /// is out too.
    fn follow(&mut self, status: &UpdateStatus, now: Instant) {
        let Some((kind, delivery)) = &mut self.current else {
            return;
        };
        if !delivery.answered_by(status) {
            return;
        }
        let (kind, over) = (*kind, delivery.over());
        match self.kind(kind).answer(status) {
            Answer::GoesOn => {
                if over {
                    self.finish(kind, Sent::Yes);
                }
            }
            Answer::Refused => {
                tracing::warn!(?kind, app_update = ?status.app_update, os_update = ?status.os_update, "the Device refused the package; sending no more of it");
                self.finish(kind, Sent::EndedByRefusal);
            }
            Answer::Busy => {
                tracing::info!(?kind, app_update = ?status.app_update, os_update = ?status.os_update, "the Device is busy with another Device update; trying again later");
                self.finish(kind, Sent::No);
                self.busy = Some((kind, now + RETRY_DELAY));
            }
        }
    }

    fn finish(&mut self, kind: Kind, sent: Sent) {
        self.current = None;
        self.sent.set(kind, sent);
    }

    /// Whether a part waits to go out ([`next_part`](Self::next_part)).
    pub(crate) fn sending(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|(_, delivery)| delivery.sending())
    }

    /// The next part to send, while [`sending`](Self::sending); `None`
    /// otherwise.
    pub(crate) fn next_part(&mut self) -> Option<UpdatePart> {
        let (kind, delivery) = self.current.as_mut()?;
        let kind = *kind;
        if !delivery.sending() {
            return None;
        }
        let next = delivery.next_part();
        let percent = delivery.percent();
        let over = delivery.over();
        match next {
            Next::Part(part) => {
                self.kind(kind).show_sending(percent);
                Some(part)
            }
            Next::Ended(end) => {
                self.kind(kind).show_sent();
                if over {
                    self.finish(kind, Sent::Yes);
                    self.decide();
                }
                Some(end)
            }
            Next::Unreadable(error) => {
                tracing::error!(?kind, %error, "cannot read the package being sent; offering it no more");
                self.kind(kind).withdraw();
                self.finish(kind, Sent::Yes);
                self.decide();
                None
            }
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
    use crate::app_update::fixtures::{self as app_fixtures, NEW, OLD, app};
    use crate::app_update::{AppUpdateProgress, BundledApp};
    use crate::os_update::OsUpdateProgress;
    use crate::os_update::fixtures::{OfferedOs, offered};
    use protocol::{
        AppUpdateState, OsIdentity, OsUpdateState, PackageIdentity, RefusedReason, RollbackReason,
    };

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

    /// A Device that runs the Device app [`OLD`] on TinyThing OS [`OLD`].
    fn old_device() -> UpdateStatus {
        UpdateStatus {
            os: Some(OsIdentity {
                version: OLD,
                sha256: Some(app(OLD, 1).sha256),
                image: protocol::ImageKind::Dev,
            }),
            ..app_fixtures::running(OLD, 1)
        }
    }

    /// An UpdateRun offering what it is given, with Now Playing from the
    /// sender it keeps.
    struct Setup {
        run: UpdateRun,
        updates: DeviceUpdates,
        now_playing: watch::Sender<Option<NowPlaying>>,
        _os: Option<OfferedOs>,
    }

    fn setup(os: Option<OfferedOs>, app: bool, playing: bool) -> Setup {
        let updates = DeviceUpdates {
            app: AppUpdates::new(
                app.then(|| BundledApp::new(app_fixtures::package(150 * 1024)).unwrap()),
            ),
            os: OsUpdates::new(os.as_ref().map(|os| os.bundled.clone())),
        };
        let (now_playing, receiver) = watch::channel(
            playing
                .then(|| now_playing(PlaybackState::Playing))
                .flatten(),
        );
        Setup {
            run: updates.run(receiver),
            updates,
            now_playing,
            _os: os,
        }
    }

    impl Setup {
        fn os_identity(&self) -> PackageIdentity {
            self.updates.os.bundled().unwrap().identity()
        }

        fn app_identity(&self) -> PackageIdentity {
            self.updates.app.bundled().unwrap().identity()
        }

        fn os_progress(&self) -> OsUpdateProgress {
            *self.updates.os.progress().borrow()
        }

        fn app_progress(&self) -> AppUpdateProgress {
            *self.updates.app.progress().borrow()
        }

        /// Every part that goes out until nothing waits.
        fn all_parts(&mut self) -> Vec<UpdatePart> {
            std::iter::from_fn(|| self.run.sending().then(|| self.run.next_part()).flatten())
                .collect()
        }

        /// Lets the quiet time pass and decides on it.
        async fn quiet_time_passes(&mut self) {
            tokio::time::advance(OS_UPDATE_QUIET).await;
            self.run.changed().await;
        }

        fn stop_playing(&self) {
            self.now_playing.send_replace(None);
        }
    }

    fn is_begin_os(part: Option<UpdatePart>) -> bool {
        matches!(part, Some(UpdatePart::BeginOs(_)))
    }

    fn is_begin_app(part: Option<UpdatePart>) -> bool {
        matches!(part, Some(UpdatePart::BeginApp(_)))
    }

    #[tokio::test(start_paused = true)]
    async fn the_os_goes_first_once_nothing_has_played_for_the_quiet_time() {
        let mut both = setup(Some(offered(NEW)), true, false);
        both.run.status(&old_device());
        assert!(!both.run.sending(), "nothing plays, but only for a moment");
        assert_eq!(
            both.os_progress(),
            OsUpdateProgress::Waiting { version: NEW }
        );

        both.quiet_time_passes().await;

        assert!(is_begin_os(both.run.next_part()));
        let parts = both.all_parts();
        assert_eq!(parts.last(), Some(&UpdatePart::End));
        assert!(
            parts
                .iter()
                .all(|part| !matches!(part, UpdatePart::BeginApp(_))),
            "no Device app alongside"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_device_app_goes_while_the_os_waits_for_something_that_plays() {
        let mut both = setup(Some(offered(NEW)), true, true);
        both.run.status(&old_device());
        assert!(is_begin_app(both.run.next_part()));
        assert_eq!(
            both.os_progress(),
            OsUpdateProgress::Waiting { version: NEW }
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_os_waits_until_a_status_answered_the_begin_of_the_device_app() {
        let mut both = setup(Some(offered(NEW)), true, true);
        both.run.status(&old_device());
        let parts = both.all_parts();
        assert_eq!(
            parts.last(),
            Some(&UpdatePart::End),
            "the Device app is out"
        );

        // Nothing plays any more, and the Device has not answered the Begin.
        both.stop_playing();
        both.run.changed().await;
        both.quiet_time_passes().await;
        assert!(!both.run.sending());
        assert_eq!(
            both.os_progress(),
            OsUpdateProgress::Waiting { version: NEW }
        );
        both.run.status(&UpdateStatus {
            installed_app: Some(app(OLD, 8)),
            ..old_device()
        });
        assert!(!both.run.sending(), "a status that does not answer it");

        // The answer: the Device app arrived and is installed.
        both.run.status(&UpdateStatus {
            app_update: AppUpdateState::Trial {
                app: both.app_identity(),
            },
            begins: 1,
            ..old_device()
        });
        assert!(!both.run.sending(), "a Device update is under way");

        both.run.status(&UpdateStatus {
            installed_app: Some(both.app_identity()),
            begins: 1,
            ..old_device()
        });
        assert!(is_begin_os(both.run.next_part()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_refusal_that_answers_the_begin_ends_the_sending() {
        let mut os = setup(Some(offered(NEW)), false, false);
        os.run.status(&old_device());
        os.quiet_time_passes().await;
        assert!(is_begin_os(os.run.next_part()));

        let refused = UpdateStatus {
            os_update: OsUpdateState::Refused {
                reason: RefusedReason::UntrustedKey,
                os: None,
            },
            begins: 1,
            ..old_device()
        };
        os.run.status(&refused);

        assert!(!os.run.sending(), "no more chunks");
        assert!(matches!(os.os_progress(), OsUpdateProgress::Failed { .. }));
        os.run.status(&UpdateStatus {
            begins: 1,
            ..old_device()
        });
        assert!(!os.run.sending(), "not again over this connection");
    }

    #[tokio::test(start_paused = true)]
    async fn a_refusal_from_before_the_begin_does_not_end_the_sending() {
        // The Device still shows the refusal of an earlier try of this very
        // package, and repeats it as other fields change before it has
        // handled the Begin.
        let mut os = setup(Some(offered(NEW)), false, false);
        let earlier = UpdateStatus {
            os_update: OsUpdateState::Refused {
                reason: RefusedReason::Storage,
                os: Some(os.os_identity()),
            },
            begins: 4,
            ..old_device()
        };
        os.run.status(&earlier);
        os.quiet_time_passes().await;
        assert!(is_begin_os(os.run.next_part()));

        os.run.status(&UpdateStatus {
            installed_app: Some(app(OLD, 8)),
            ..earlier.clone()
        });

        assert!(os.run.sending(), "the refusal repeated, not answered");
        assert!(matches!(os.os_progress(), OsUpdateProgress::Sending { .. }));
        os.run.status(&UpdateStatus {
            begins: 5,
            ..earlier
        });
        assert!(!os.run.sending(), "the same refusal, answering the Begin");
    }

    #[tokio::test(start_paused = true)]
    async fn a_refusal_that_comes_with_a_later_chunk_ends_the_sending() {
        // A chunk that cannot be stored is refused without a Begin: `begins`
        // stays where the answer to the Begin left it.
        let mut app_only = setup(None, true, false);
        app_only.run.status(&old_device());
        assert!(is_begin_app(app_only.run.next_part()));
        app_only.run.status(&UpdateStatus {
            app_update: AppUpdateState::Receiving,
            begins: 1,
            ..old_device()
        });
        assert!(app_only.run.sending());

        app_only.run.status(&UpdateStatus {
            app_update: AppUpdateState::Refused {
                reason: RefusedReason::Storage,
                app: Some(app_only.app_identity()),
            },
            begins: 1,
            ..old_device()
        });

        assert!(!app_only.run.sending());
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_device_gets_the_package_again_after_the_retry_delay() {
        let mut both = setup(Some(offered(NEW)), true, false);
        both.run.status(&old_device());
        both.quiet_time_passes().await;
        assert!(is_begin_os(both.run.next_part()));
        let sending = both.os_progress();

        both.run.status(&UpdateStatus {
            os_update: OsUpdateState::Refused {
                reason: RefusedReason::Busy,
                os: Some(both.os_identity()),
            },
            begins: 1,
            ..old_device()
        });
        assert!(!both.run.sending());
        assert_eq!(both.os_progress(), sending, "the progress stays");

        let idle = UpdateStatus {
            begins: 1,
            ..old_device()
        };
        both.run.status(&idle);
        assert!(
            !both.run.sending(),
            "nothing at once, the Device app neither"
        );
        assert_eq!(both.os_progress(), sending);

        let busy_since = Instant::now();
        both.run.changed().await;
        assert_eq!(busy_since.elapsed(), RETRY_DELAY);
        assert!(is_begin_os(both.run.next_part()), "the OS still goes first");
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_device_gets_the_device_app_again_too() {
        let mut app_only = setup(None, true, false);
        app_only.run.status(&old_device());
        assert!(is_begin_app(app_only.run.next_part()));

        app_only.run.status(&UpdateStatus {
            app_update: AppUpdateState::Refused {
                reason: RefusedReason::Busy,
                app: Some(app_only.app_identity()),
            },
            begins: 1,
            ..old_device()
        });
        assert!(!app_only.run.sending());
        assert!(matches!(
            app_only.app_progress(),
            AppUpdateProgress::Sending { .. }
        ));

        app_only.run.changed().await;
        assert!(is_begin_app(app_only.run.next_part()));
    }

    #[tokio::test(start_paused = true)]
    async fn an_os_package_that_cannot_be_read_is_offered_no_more() {
        let mut os = setup(Some(offered(NEW).unreadable()), false, false);
        os.run.status(&old_device());
        os.quiet_time_passes().await;

        assert!(is_begin_os(os.run.next_part()));
        assert_eq!(os.run.next_part(), None, "no End after the Begin");
        assert!(!os.run.sending());
        assert_eq!(os.os_progress(), OsUpdateProgress::Idle);

        let mut next_connection = os.updates.run(os.now_playing.subscribe());
        next_connection.status(&old_device());
        tokio::time::advance(OS_UPDATE_QUIET).await;
        next_connection.changed().await;
        assert!(!next_connection.sending());
    }

    /// A Device app run that sent everything, and the Device took it in.
    async fn app_all_sent() -> Setup {
        let mut app_only = setup(None, true, false);
        app_only.run.status(&old_device());
        app_only.all_parts();
        app_only.run.status(&UpdateStatus {
            app_update: AppUpdateState::Receiving,
            begins: 1,
            ..old_device()
        });
        app_only
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_that_ends_after_the_end_was_sent_shows_nothing_more() {
        let Setup { run, updates, .. } = app_all_sent().await;
        assert!(matches!(
            *updates.app.progress().borrow(),
            AppUpdateProgress::Sending {
                percent: Percent::MAX,
                ..
            }
        ));

        drop(run);

        assert_eq!(*updates.app.progress().borrow(), AppUpdateProgress::Idle);
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_that_ends_while_checking_shows_nothing_more() {
        let mut app_only = app_all_sent().await;
        app_only.run.status(&UpdateStatus {
            app_update: AppUpdateState::Trial {
                app: app_only.app_identity(),
            },
            begins: 1,
            ..old_device()
        });
        assert!(matches!(
            app_only.app_progress(),
            AppUpdateProgress::Checking { .. }
        ));
        let Setup { run, updates, .. } = app_only;

        drop(run);

        assert_eq!(*updates.app.progress().borrow(), AppUpdateProgress::Idle);
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_that_ends_keeps_a_failed_update_shown() {
        let mut app_only = app_all_sent().await;
        app_only.run.status(&UpdateStatus {
            app_update: AppUpdateState::RolledBack {
                app: app_only.app_identity(),
                reason: RollbackReason::Crashed,
            },
            begins: 1,
            ..old_device()
        });
        let failed = app_only.app_progress();
        assert!(matches!(failed, AppUpdateProgress::Failed { .. }));
        let Setup { run, updates, .. } = app_only;

        drop(run);

        assert_eq!(*updates.app.progress().borrow(), failed);
    }
}
