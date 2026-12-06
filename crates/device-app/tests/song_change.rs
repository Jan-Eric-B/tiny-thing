//! Seam 3 (Slint testing backend): a song change fades the new song's
//! Artwork, Backdrop, title and artist in over the previous song's, while
//! play/pause, the controls and the progress never fade. A new song waits
//! for its own Artwork, up to `ARTWORK_WAIT` from its first Now Playing:
//! for a Now Playing that names Artwork of its own, and for that Artwork to
//! be here. So it fades in once with its Artwork, never over the previous
//! song's image or the empty Artwork box.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_app::screen::{ARTWORK_WAIT, Screen};
use device_app::{AppWindow, Look, Motion};
use i_slint_backend_testing::ElementHandle;
use protocol::local::DaemonMessage;
use protocol::{
    Artwork, ArtworkId, Image, NowPlaying, PlaybackRate, PlaybackState, Progress, Rgb, RgbPixels,
    SCREEN_HEIGHT, SCREEN_WIDTH,
};
use slint::{Color, ComponentHandle};
use std::time::Duration;

struct Harness {
    window: AppWindow,
    screen: Screen,
}

impl Harness {
    /// A window showing "Teardrop" with its Artwork (id 1), the fade it
    /// came with finished.
    fn showing_teardrop() -> Self {
        device_app::fonts::install_repo_fonts().unwrap();
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let screen = Screen::new(&window, |_| {});
        window.show().unwrap();
        let harness = Self { window, screen };
        harness.report("Teardrop", PlaybackState::Playing, Some(1));
        harness.send_artwork(1);
        harness.advance(harness.fade());
        assert_eq!(harness.opacity("Teardrop"), 1.0);
        harness
    }

    /// How long a song change fades.
    fn fade(&self) -> Duration {
        let millis = self.window.global::<Motion>().get_song_fade();
        Duration::from_millis(u64::try_from(millis).unwrap())
    }

    fn advance(&self, duration: Duration) {
        i_slint_backend_testing::mock_elapsed_time(duration);
    }

    fn report(&self, title: &str, playback: PlaybackState, artwork: Option<u64>) {
        self.report_song(title, "Massive Attack", playback, artwork);
    }

    fn report_song(
        &self,
        title: &str,
        artist: &str,
        playback: PlaybackState,
        artwork: Option<u64>,
    ) {
        self.screen.show(DaemonMessage::NowPlaying(Some(NowPlaying {
            title: title.to_owned(),
            artist: artist.to_owned(),
            playback,
            artwork: artwork.map(ArtworkId),
            progress: Some(
                Progress::new(
                    Duration::from_secs(40),
                    Duration::from_secs(331),
                    PlaybackRate::NORMAL,
                    true,
                )
                .unwrap(),
            ),
        })));
    }

    fn send_artwork(&self, id: u64) {
        self.screen.show(DaemonMessage::Artwork(artwork(id)));
    }

    fn send_unavailable(&self, id: u64) {
        self.screen
            .show(DaemonMessage::ArtworkUnavailable(ArtworkId(id)));
    }

    fn element(&self, label: &str) -> ElementHandle {
        ElementHandle::find_by_accessible_label(&self.window, label)
            .next()
            .unwrap_or_else(|| panic!("nothing labelled {label:?} shown"))
    }

    /// The opacity the element labelled `label` is drawn with.
    fn opacity(&self, label: &str) -> f32 {
        self.element(label).computed_opacity()
    }

    fn backdrop_opacity(&self) -> f32 {
        ElementHandle::find_by_element_id(&self.window, "AppWindow::backdrop")
            .next()
            .expect("no Backdrop shown")
            .computed_opacity()
    }

    /// The element with the id `id` in the window.
    fn element_with_id(&self, id: &str) -> ElementHandle {
        ElementHandle::find_by_element_id(&self.window, &format!("AppWindow::{id}"))
            .next()
            .unwrap_or_else(|| panic!("no {id:?} shown"))
    }

    /// The Accent the controls and the progress bar are drawn in.
    fn accent(&self) -> Color {
        self.window.get_shown_accent()
    }

    /// How many fades have started so far.
    fn fades(&self) -> i32 {
        self.window.get_fades()
    }

    /// The title shown.
    fn title(&self) -> String {
        self.window.get_look().title.into()
    }

    /// Whether the previous song still shows beneath the new one.
    fn previous_song_shows(&self) -> bool {
        ElementHandle::find_by_element_id(&self.window, "AppWindow::previous-song")
            .next()
            .is_some()
    }
}

fn image((width, height): (u32, u32), color: [u8; 3]) -> Image {
    Image::encode(&RgbPixels {
        width,
        height,
        rgb: color.repeat((width * height) as usize),
    })
    .unwrap()
}

fn artwork(id: u64) -> Artwork {
    let shade = u8::try_from(id * 40 % 256).unwrap();
    Artwork::new(
        ArtworkId(id),
        image((352, 352), [shade, 30, 40]),
        image((SCREEN_WIDTH, SCREEN_HEIGHT), [shade / 4, 10, 12]),
        Rgb {
            r: 255,
            g: 200,
            b: shade,
        },
    )
    .unwrap()
}

#[test]
fn a_song_change_fades_the_new_song_in_over_the_previous_one() {
    let harness = Harness::showing_teardrop();

    harness.report("Angel", PlaybackState::Playing, Some(2));
    harness.send_artwork(2);

    assert!(harness.previous_song_shows());
    for label in ["Angel", "Artwork"] {
        assert_eq!(harness.opacity(label), 0.0, "{label} at the start");
    }
    assert_eq!(harness.backdrop_opacity(), 0.0);
    // The same artist in the same place stays as it is.
    assert_eq!(harness.opacity("Massive Attack"), 1.0);

    harness.advance(harness.fade() / 2);
    for label in ["Angel", "Artwork"] {
        let halfway = harness.opacity(label);
        assert!(0.1 < halfway && halfway < 0.9, "{label} halfway: {halfway}");
    }

    harness.advance(harness.fade() / 2);
    for label in ["Angel", "Massive Attack", "Artwork"] {
        assert_eq!(harness.opacity(label), 1.0, "{label} at the end");
    }
    assert_eq!(harness.backdrop_opacity(), 1.0);
    assert!(!harness.previous_song_shows());
}

#[test]
fn the_previous_song_beneath_is_not_read_out() {
    let harness = Harness::showing_teardrop();

    harness.report("Angel", PlaybackState::Playing, Some(2));
    harness.send_artwork(2);
    harness.advance(Duration::from_millis(10));

    assert!(harness.previous_song_shows());
    assert!(
        ElementHandle::find_by_accessible_label(&harness.window, "Teardrop")
            .next()
            .is_none()
    );
}

#[test]
fn a_new_artist_fades_in_too() {
    let harness = Harness::showing_teardrop();

    harness
        .screen
        .show(DaemonMessage::NowPlaying(Some(NowPlaying {
            title: "Teardrop".to_owned(),
            artist: "Elizabeth Fraser".to_owned(),
            playback: PlaybackState::Playing,
            artwork: Some(ArtworkId(1)),
            progress: None,
        })));
    // A new song with the Artwork shown waits for one of its own until the
    // wait runs out.
    harness.advance(ARTWORK_WAIT);

    assert_eq!(harness.opacity("Elizabeth Fraser"), 0.0);
    harness.advance(harness.fade());
    assert_eq!(harness.opacity("Elizabeth Fraser"), 1.0);
}

#[test]
fn play_and_pause_do_not_fade() {
    let harness = Harness::showing_teardrop();

    harness.report("Teardrop", PlaybackState::Paused, Some(1));

    assert!(!harness.previous_song_shows());
    for label in ["Teardrop", "Artwork", "Play"] {
        assert_eq!(harness.opacity(label), 1.0, "{label}");
    }
    assert_eq!(harness.backdrop_opacity(), 1.0);
}

#[test]
fn the_controls_and_the_progress_do_not_fade_with_a_song_change() {
    let harness = Harness::showing_teardrop();

    harness.report("Angel", PlaybackState::Paused, Some(2));

    for label in ["Previous", "Play", "Next", "Progress"] {
        assert_eq!(harness.opacity(label), 1.0, "{label}");
    }
}

#[test]
fn artwork_that_arrives_early_in_the_fade_after_the_wait_joins_it() {
    let harness = Harness::showing_teardrop();
    harness.report("Angel", PlaybackState::Playing, Some(2));
    harness.advance(ARTWORK_WAIT);
    let early = Duration::from_millis(80);
    harness.advance(early);

    harness.send_artwork(2);

    assert_eq!(harness.opacity("Artwork"), harness.opacity("Angel"));
    harness.advance(harness.fade() - early);
    assert_eq!(harness.opacity("Artwork"), 1.0);
    assert!(!harness.previous_song_shows());
}

#[test]
fn artwork_that_arrives_after_the_fade_fades_in_under_text_that_stays() {
    let harness = Harness::showing_teardrop();
    harness.report("Angel", PlaybackState::Playing, Some(2));
    harness.advance(ARTWORK_WAIT);
    harness.advance(harness.fade());

    harness.send_artwork(2);

    assert_eq!(harness.opacity("Artwork"), 0.0);
    assert_eq!(harness.opacity("Angel"), 1.0, "the title stays");
    harness.advance(harness.fade());
    assert_eq!(harness.opacity("Artwork"), 1.0);
}

/// The Accent of `artwork(id)`.
fn accent_of(id: u64) -> Color {
    let Rgb { r, g, b } = artwork(id).accent();
    Color::from_rgb_u8(r, g, b)
}

#[test]
fn the_next_song_of_an_album_shows_when_the_wait_ends_with_its_cover_steady() {
    let harness = Harness::showing_teardrop();
    let fades = harness.fades();

    // The same cover: it cannot be told from a song whose own image is late.
    harness.report("Teardrop (Live)", PlaybackState::Playing, Some(1));
    harness.advance(ARTWORK_WAIT - Duration::from_millis(1));
    assert_eq!(harness.title(), "Teardrop");
    assert_eq!(harness.fades(), fades, "no fade yet");
    harness.advance(Duration::from_millis(1));

    assert_eq!(harness.title(), "Teardrop (Live)");
    assert_eq!(harness.opacity("Teardrop (Live)"), 0.0);
    assert_eq!(harness.opacity("Artwork"), 1.0, "at the start");
    harness.advance(harness.fade() / 2);
    assert_eq!(harness.opacity("Artwork"), 1.0, "halfway");
    harness.advance(harness.fade() / 2);
    assert_eq!(harness.opacity("Artwork"), 1.0, "at the end");
    assert_eq!(harness.opacity("Teardrop (Live)"), 1.0);
    assert_eq!(harness.fades(), fades + 1);
}

#[test]
fn artwork_that_arrives_late_in_the_fade_fades_in_on_its_own() {
    let harness = Harness::showing_teardrop();
    harness.report("Angel", PlaybackState::Playing, Some(2));
    harness.advance(ARTWORK_WAIT);
    let late = harness.fade() * 9 / 10;
    harness.advance(late);

    harness.send_artwork(2);

    assert_eq!(harness.opacity("Artwork"), 0.0);
    assert_eq!(harness.opacity("Angel"), 1.0, "the title stays");
    let previous = harness.window.get_previous();
    assert_eq!(previous.title, "Angel");
    assert!(previous.has_artwork && !previous.artwork_shown);
    harness.advance(harness.fade());
    assert_eq!(harness.opacity("Artwork"), 1.0);
    assert!(!harness.previous_song_shows());
}

#[test]
fn a_title_that_changes_late_in_the_fade_fades_in_over_the_one_shown() {
    let harness = Harness::showing_teardrop();
    harness.report_song(
        "Teardrop",
        "Elizabeth Fraser",
        PlaybackState::Playing,
        Some(1),
    );
    harness.advance(ARTWORK_WAIT);
    harness.advance(harness.fade() * 9 / 10);
    assert_eq!(harness.opacity("Teardrop"), 1.0, "the title stays");

    // A song with Artwork of its own that is here shows at once.
    harness.send_artwork(2);
    harness.report_song("Angel", "Elizabeth Fraser", PlaybackState::Playing, Some(2));

    assert_eq!(harness.opacity("Angel"), 0.0);
    assert_eq!(harness.window.get_previous().title, "Teardrop");
    harness.advance(harness.fade());
    assert_eq!(harness.opacity("Angel"), 1.0);
}

#[test]
fn the_song_beneath_is_the_one_shown_before_the_change_in_its_places() {
    let harness = Harness::showing_teardrop();
    let before = harness.window.get_look();
    let title = harness.element("Teardrop");
    let artist = harness.element("Massive Attack");
    let artwork_box = harness.element_with_id("artwork-box");
    let places = [
        (title.absolute_position(), title.size()),
        (artist.absolute_position(), artist.size()),
        (artwork_box.absolute_position(), artwork_box.size()),
    ];

    harness.report_song("Angel", "Elizabeth Fraser", PlaybackState::Playing, Some(2));
    harness.send_artwork(2);
    harness.advance(Duration::from_millis(10));

    let previous = harness.window.get_previous();
    assert_eq!(previous.title, "Teardrop");
    assert_eq!(previous.artist, "Massive Attack");
    assert!(previous.artwork_shown);
    assert!(previous.artwork == before.artwork);
    assert!(previous.backdrop == before.backdrop);
    // The previous song's text is not read out, so it shows only by where
    // it is drawn.
    for (id, place) in ["previous-title", "previous-artist", "previous-artwork-box"]
        .into_iter()
        .zip(places)
    {
        let element = harness.element_with_id(id);
        assert_eq!((element.absolute_position(), element.size()), place, "{id}");
    }
}

#[test]
fn the_accent_fades_with_the_song_and_ends_with_it() {
    let harness = Harness::showing_teardrop();
    assert_eq!(harness.accent(), accent_of(1));

    harness.report("Angel", PlaybackState::Playing, Some(2));
    harness.advance(Duration::from_millis(80));
    assert_eq!(
        harness.accent(),
        accent_of(1),
        "while the Artwork is on its way"
    );
    harness.send_artwork(2);
    assert_eq!(harness.accent(), accent_of(1), "at the start");

    harness.advance(harness.fade() / 2);
    let halfway = harness.accent();
    assert_eq!(halfway.green(), 200, "never towards white: {halfway:?}");
    assert!(
        40 < halfway.blue() && halfway.blue() < 80,
        "halfway: {halfway:?}"
    );
    harness.advance(harness.fade() - harness.fade() / 2);
    assert_eq!(harness.accent(), accent_of(2), "with the end of the fade");
}

#[test]
fn the_previous_song_is_let_go_once_the_fade_ends() {
    let harness = Harness::showing_teardrop();
    harness.report("Angel", PlaybackState::Playing, Some(2));
    harness.send_artwork(2);
    assert_eq!(harness.window.get_previous().title, "Teardrop");

    harness.advance(harness.fade());

    assert!(harness.window.get_previous() == Look::default());
}

/// Whether the screen shows the empty Artwork box: Now Playing has Artwork
/// that is not here.
fn shows_placeholder(look: &Look) -> bool {
    look.has_artwork && !look.artwork_shown
}

#[test]
fn a_new_song_shows_the_previous_one_until_its_artwork_arrives_then_fades_once() {
    let harness = Harness::showing_teardrop();

    harness.report("Angel", PlaybackState::Playing, Some(2));
    harness.advance(Duration::from_millis(100));

    assert_eq!(harness.window.get_look().title, "Teardrop");
    assert!(!shows_placeholder(&harness.window.get_look()));
    assert!(!harness.previous_song_shows(), "no fade yet");
    assert_eq!(harness.opacity("Teardrop"), 1.0);
    assert_eq!(harness.opacity("Artwork"), 1.0);

    harness.send_artwork(2);

    assert_eq!(harness.window.get_previous().title, "Teardrop");
    assert!(harness.window.get_previous().artwork_shown);
    for label in ["Angel", "Artwork"] {
        assert_eq!(harness.opacity(label), 0.0, "{label} at the start");
    }
    for _ in 0..10 {
        harness.advance(harness.fade() / 10);
        assert!(!shows_placeholder(&harness.window.get_look()));
        assert!(!shows_placeholder(&harness.window.get_previous()));
    }
    for label in ["Angel", "Artwork"] {
        assert_eq!(harness.opacity(label), 1.0, "{label} at the end");
    }
    assert!(!harness.previous_song_shows());
}

#[test]
fn a_new_song_whose_artwork_takes_too_long_shows_with_the_empty_box() {
    let harness = Harness::showing_teardrop();
    harness.report("Angel", PlaybackState::Playing, Some(2));

    harness.advance(ARTWORK_WAIT - Duration::from_millis(1));
    assert_eq!(harness.window.get_look().title, "Teardrop");
    harness.advance(Duration::from_millis(1));

    let look = harness.window.get_look();
    assert_eq!(look.title, "Angel");
    assert!(shows_placeholder(&look));
    assert_eq!(harness.window.get_previous().title, "Teardrop");
    assert_eq!(harness.opacity("Angel"), 0.0, "it fades in");
}

#[test]
fn another_song_during_the_wait_replaces_the_one_waiting() {
    let harness = Harness::showing_teardrop();
    harness.report("Angel", PlaybackState::Playing, Some(2));
    harness.advance(Duration::from_millis(100));

    harness.report("Protection", PlaybackState::Playing, Some(3));
    harness.send_artwork(2);

    assert_eq!(harness.window.get_look().title, "Teardrop", "Angel is gone");
    harness.send_artwork(3);
    assert_eq!(harness.window.get_look().title, "Protection");
    assert!(harness.window.get_look().artwork_shown);
    assert_eq!(harness.window.get_previous().title, "Teardrop");
}

#[test]
fn a_song_replacing_the_one_waiting_waits_no_longer_than_the_first_did() {
    let harness = Harness::showing_teardrop();
    harness.report("Angel", PlaybackState::Playing, Some(2));
    harness.advance(Duration::from_millis(200));
    harness.report("Protection", PlaybackState::Playing, Some(3));
    assert_eq!(harness.window.get_look().title, "Teardrop");

    harness.advance(ARTWORK_WAIT - Duration::from_millis(200));

    assert_eq!(harness.window.get_look().title, "Protection");
    assert!(shows_placeholder(&harness.window.get_look()));
}

#[test]
fn nothing_playing_during_the_wait_replaces_the_song_waiting() {
    let harness = Harness::showing_teardrop();
    harness.report("Angel", PlaybackState::Playing, Some(2));
    assert_eq!(harness.window.get_look().title, "Teardrop");

    harness.screen.show(DaemonMessage::NowPlaying(None));

    assert_eq!(harness.window.get_look().title, "");
    harness.send_artwork(2);
    harness.advance(ARTWORK_WAIT);
    assert_eq!(harness.window.get_look().title, "", "Angel never shows");
}

#[test]
fn artwork_that_cannot_be_had_ends_the_wait_at_once() {
    let harness = Harness::showing_teardrop();
    harness.report("Angel", PlaybackState::Playing, Some(2));
    harness.advance(Duration::from_millis(50));
    assert_eq!(harness.window.get_look().title, "Teardrop");

    harness.send_unavailable(2);

    let look = harness.window.get_look();
    assert_eq!(look.title, "Angel");
    assert!(!look.has_artwork, "shown without Artwork");
    assert_eq!(harness.window.get_previous().title, "Teardrop");
}

#[test]
fn the_play_pause_control_follows_the_song_waiting_at_once() {
    let harness = Harness::showing_teardrop();

    harness.report("Angel", PlaybackState::Paused, Some(2));

    assert_eq!(harness.window.get_look().title, "Teardrop");
    harness.element("Play");
    harness.report("Angel", PlaybackState::Playing, Some(2));
    harness.element("Pause");
    assert_eq!(harness.window.get_look().title, "Teardrop");
    harness.send_artwork(2);
    assert_eq!(harness.window.get_look().title, "Angel");
    assert!(harness.window.get_playing());
}

#[test]
fn artwork_that_arrives_before_its_song_leaves_the_song_shown_as_it_is_and_does_not_wait() {
    let harness = Harness::showing_teardrop();
    let shown = harness.window.get_look();

    // The Device daemon may send a kept Artwork just before its Now Playing.
    harness.send_artwork(2);

    assert!(harness.window.get_look() == shown);
    assert!(!harness.previous_song_shows());
    harness.report("Angel", PlaybackState::Playing, Some(2));
    let look = harness.window.get_look();
    assert_eq!(look.title, "Angel");
    assert!(look.artwork_shown);
}

#[test]
fn the_first_song_waits_for_its_artwork_too() {
    device_app::fonts::install_repo_fonts().unwrap();
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    let screen = Screen::new(&window, |_| {});
    window.show().unwrap();
    let harness = Harness { window, screen };

    harness.report("Teardrop", PlaybackState::Playing, Some(1));

    assert!(!harness.window.get_has_now_playing(), "nothing shows yet");
    harness.send_artwork(1);
    let look = harness.window.get_look();
    assert_eq!(look.title, "Teardrop");
    assert!(look.artwork_shown);
    assert!(harness.window.get_has_now_playing());
}

#[test]
fn the_first_song_since_start_up_without_artwork_shows_at_once() {
    device_app::fonts::install_repo_fonts().unwrap();
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    let screen = Screen::new(&window, |_| {});
    window.show().unwrap();
    let harness = Harness { window, screen };

    // What the Device daemon kept: a song change settled already.
    harness.report("Lecture 3", PlaybackState::Playing, None);

    assert_eq!(harness.title(), "Lecture 3");
}

#[test]
fn a_song_without_artwork_after_nothing_playing_waits_for_artwork_of_its_own() {
    device_app::fonts::install_repo_fonts().unwrap();
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    let screen = Screen::new(&window, |_| {});
    window.show().unwrap();
    let harness = Harness { window, screen };
    harness.screen.show(DaemonMessage::NowPlaying(None));

    // A player starting: the title first, its image a moment later.
    harness.report("Lecture 3", PlaybackState::Playing, None);
    assert!(!harness.window.get_has_now_playing(), "nothing shows yet");
    harness.advance(Duration::from_millis(100));
    harness.report("Lecture 3", PlaybackState::Playing, Some(1));
    harness.send_artwork(1);

    let look = harness.window.get_look();
    assert_eq!(look.title, "Lecture 3");
    assert!(look.artwork_shown);
}

#[test]
fn a_youtube_hover_preview_fades_once_to_its_own_artwork() {
    let harness = Harness::showing_teardrop();
    let teardrop = harness.window.get_look();
    let fades = harness.fades();

    // The burst a browser reports for one hover over a YouTube thumbnail:
    // the new title, paused, still with the previous video's thumbnail;
    // 5 ms later playing; 40 ms after the title its own thumbnail, which
    // the Device daemon then fetches.
    harness.report("Angel", PlaybackState::Paused, Some(1));
    harness.advance(Duration::from_millis(5));
    harness.report("Angel", PlaybackState::Playing, Some(1));
    harness.advance(Duration::from_millis(35));
    harness.report("Angel", PlaybackState::Playing, Some(2));
    harness.advance(Duration::from_millis(20));
    assert!(
        harness.window.get_look() == teardrop,
        "the previous song shows meanwhile"
    );
    harness.element("Pause");

    harness.send_artwork(2);

    let angel = harness.window.get_look();
    assert_eq!(angel.title, "Angel");
    assert!(angel.artwork_shown && angel.artwork != teardrop.artwork);
    for _ in 0..10 {
        let look = harness.window.get_look();
        assert!(
            look.title != "Angel" || look.artwork != teardrop.artwork,
            "the new title over the previous thumbnail"
        );
        harness.advance(harness.fade() / 10);
    }
    assert_eq!(harness.opacity("Angel"), 1.0);
    assert_eq!(harness.fades(), fades + 1, "one fade");

    // Leaving the thumbnail pauses the preview, at once and without a fade.
    harness.advance(Duration::from_secs(2));
    harness.report("Angel", PlaybackState::Paused, Some(2));
    harness.element("Play");
    assert_eq!(harness.fades(), fades + 1);
}

#[test]
fn a_song_whose_image_comes_216_ms_after_its_title_fades_once() {
    let harness = Harness::showing_teardrop();
    let fades = harness.fades();

    // TIDAL reports the new title with the previous image first (ticket 05).
    harness.report("Angel", PlaybackState::Playing, Some(1));
    harness.advance(Duration::from_millis(216));
    harness.report("Angel", PlaybackState::Playing, Some(2));
    harness.advance(Duration::from_millis(20));
    assert_eq!(harness.title(), "Teardrop");

    harness.send_artwork(2);

    let look = harness.window.get_look();
    assert_eq!(look.title, "Angel");
    assert!(look.artwork_shown);
    assert_eq!(harness.opacity("Artwork"), 0.0);
    harness.advance(harness.fade());
    assert_eq!(harness.opacity("Artwork"), 1.0);
    assert_eq!(harness.fades(), fades + 1, "one fade");
}

#[test]
fn a_new_song_without_artwork_shows_when_the_wait_ends() {
    let harness = Harness::showing_teardrop();

    harness.report("Lecture 3", PlaybackState::Playing, None);
    harness.advance(ARTWORK_WAIT - Duration::from_millis(1));
    assert_eq!(harness.title(), "Teardrop");
    harness.advance(Duration::from_millis(1));

    let look = harness.window.get_look();
    assert_eq!(look.title, "Lecture 3");
    assert!(!look.has_artwork);
    assert_eq!(harness.opacity("Lecture 3"), 0.0, "it fades in");
}

#[test]
fn a_song_that_goes_back_to_the_one_shown_within_the_wait_changes_nothing() {
    let harness = Harness::showing_teardrop();
    let teardrop = harness.window.get_look();
    let fades = harness.fades();

    // A hover preview that ends before its thumbnail comes.
    harness.report("Angel", PlaybackState::Paused, Some(1));
    harness.advance(Duration::from_millis(50));
    harness.report("Teardrop", PlaybackState::Playing, Some(1));
    harness.advance(ARTWORK_WAIT);

    assert!(harness.window.get_look() == teardrop);
    assert_eq!(harness.fades(), fades);
    harness.element("Pause");
}

#[test]
fn songs_that_keep_changing_keep_the_screen_behind_no_longer_than_the_wait() {
    let harness = Harness::showing_teardrop();

    // A player that flaps between two songs without Artwork every 100 ms:
    // each one is a new song, but the wait counts from the first.
    for title in ["Angel", "Protection", "Angel"] {
        harness.report(title, PlaybackState::Playing, None);
        harness.advance(Duration::from_millis(100));
    }

    assert_eq!(harness.title(), "Angel");
}

#[test]
fn the_artwork_shown_before_nothing_playing_is_not_a_new_songs_own() {
    let harness = Harness::showing_teardrop();
    harness.screen.show(DaemonMessage::NowPlaying(None));
    harness.advance(harness.fade());

    // A hover preview names the previous video's thumbnail until its own
    // comes.
    harness.report("Angel", PlaybackState::Paused, Some(1));
    assert!(!harness.window.get_has_now_playing(), "Angel waits");
    harness.advance(Duration::from_millis(40));
    harness.report("Angel", PlaybackState::Playing, Some(2));
    harness.send_artwork(2);

    let look = harness.window.get_look();
    assert_eq!(look.title, "Angel");
    assert!(look.artwork_shown);
    harness.advance(harness.fade());
    assert_eq!(harness.accent(), accent_of(2), "Angel's own Artwork");
}

#[test]
fn artwork_sent_again_for_the_song_shown_changes_nothing() {
    let harness = Harness::showing_teardrop();
    let teardrop = harness.window.get_look();
    let fades = harness.fades();

    // The Device daemon restarted and sends the Artwork shown once more.
    harness.send_artwork(1);

    assert!(harness.window.get_look() == teardrop);
    assert_eq!(harness.fades(), fades);
    assert!(!harness.previous_song_shows());
}

#[test]
fn the_accent_of_artwork_that_joins_a_running_fade_ends_with_it() {
    let harness = Harness::showing_teardrop();
    harness.report("Angel", PlaybackState::Playing, Some(2));
    harness.advance(ARTWORK_WAIT);
    let early = Duration::from_millis(60);
    harness.advance(early);
    // Towards the empty box's white so far.
    assert!(harness.accent().green() > 200, "{:?}", harness.accent());

    harness.send_artwork(2);

    // From here on towards the new Accent: a step of less than half the way.
    let joined = harness.accent();
    assert_eq!(joined.green(), 200, "towards white still: {joined:?}");
    assert!(40 <= joined.blue() && joined.blue() < 60, "{joined:?}");
    harness.advance(harness.fade() - early);
    assert_eq!(harness.accent(), accent_of(2), "with the end of the fade");
}

#[test]
fn a_new_artwork_for_the_song_shown_keeps_the_old_image_until_it_arrives_then_fades_once() {
    let harness = Harness::showing_teardrop();
    let teardrop = harness.window.get_look();
    let fades = harness.fades();

    harness.report("Teardrop", PlaybackState::Playing, Some(2));
    harness.advance(Duration::from_millis(100));
    assert!(
        harness.window.get_look() == teardrop,
        "the old image under the title"
    );

    harness.send_artwork(2);

    let look = harness.window.get_look();
    assert!(look.artwork_shown && look.artwork != teardrop.artwork);
    assert_eq!(harness.opacity("Artwork"), 0.0);
    assert_eq!(harness.opacity("Teardrop"), 1.0, "the title stays");
    harness.advance(harness.fade());
    assert_eq!(harness.opacity("Artwork"), 1.0);
    assert_eq!(harness.fades(), fades + 1, "one fade");
}
