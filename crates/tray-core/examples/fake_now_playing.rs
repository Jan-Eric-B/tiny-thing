//! Runs the Tray core with a fake `MediaSource` that reports one fixed Now
//! Playing and a fake `VolumeControl`, for trying the Simulator without a
//! media player and without touching the computer's Volume. Transport
//! controls from the Device are logged but change nothing, so an optimistic
//! play/pause or seek on the Device falls back after a moment; Volume steps
//! change the fake Volume, which the Device then shows. Like the Tray app,
//! it connects again whenever the Device daemon comes back, and the link
//! counts as always present, as for the Simulator. The Clock is the
//! computer's real time at the UTC offset `--utc-offset` (minutes, UTC by
//! default), in 24 hours unless `--twelve-hour`, with English dates. The
//! settings that affect the Device are `--brightness` (10 to 100 % in steps of
//! 5), `--dim-after` (minutes; turns dimming when idle on, down to
//! `--dim-brightness`) and `--screen-off-after` (minutes; turns screen off when
//! not Connected on); try them in the Simulator, whose overlay shows the
//! backlight:
//!
//! ```text
//! cargo run -p tray-core --example fake-now-playing -- --paused --brightness 60 --dim-after 1 --dim-brightness 20
//! ```
//!
//! ```text
//! cargo run -p device-daemon
//! cargo run -p device-app
//! cargo run -p tray-core --example fake-now-playing -- --title "Teardrop" --artist "Massive Attack" --artwork cover.jpg --duration 331 --position 40 --rate 1.5
//! ```
//!
//! With `--hover`, it replays what a browser reports while the mouse moves
//! over YouTube thumbnails, every `--hover-every` seconds: a new title,
//! paused, still with the previous Artwork; 5 ms later playing; 40 ms after
//! the title (`--hover-artwork-after`) its own Artwork (the next `--hover`
//! image, in turn); 2 seconds later paused. With `--hover-artwork-after 216`
//! the image comes as late as TIDAL's did in ticket 05.
//!
//! ```text
//! cargo run -p tray-core --example fake-now-playing -- --artwork a.png --hover b.png --hover c.png
//! ```

use clap::Parser;
use protocol::PlaybackRate;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, SystemTime};
use tokio::time::Instant;
use tray_core::Connection;
use tray_core::clock::{CivilDate, ComputerClock, FakeClock, HourCycle, LocalTime, UtcOffset};
use tray_core::link::{FakeLinkWatcher, Link};
use tray_core::media::{
    Artwork, FakeMediaSource, NowPlaying, PlaybackState, Progress, UnreadableArtwork,
};
use tray_core::settings::{
    Brightness, DeviceSettings, DimDelay, DimWhenIdle, ScreenOff, ScreenOffDelay,
};
use tray_core::volume::{FakeVolumeControl, Percent, Volume};

#[derive(Debug, Parser)]
struct Args {
    /// Address of the Device daemon.
    #[arg(long, default_value_t = SocketAddr::from((Ipv4Addr::LOCALHOST, protocol::DEVICE_PORT)))]
    device: SocketAddr,

    /// Title to report as Now Playing.
    #[arg(long, default_value = "Teardrop")]
    title: String,

    /// Artist to report as Now Playing.
    #[arg(long, default_value = "Massive Attack")]
    artist: String,

    /// Report Now Playing as paused instead of playing.
    #[arg(long)]
    paused: bool,

    /// Length of the song in seconds; without it, Now Playing has no
    /// progress (like a live stream).
    #[arg(long)]
    duration: Option<u64>,

    /// Position in the song at the start, in seconds.
    #[arg(long, default_value = "0")]
    position: u64,

    /// How fast the song plays, as a multiple of normal speed (above zero,
    /// at most 8).
    #[arg(long, default_value = "1", value_parser = rate)]
    rate: PlaybackRate,

    /// Image file (PNG, JPEG, BMP or WebP) to report as the Artwork.
    #[arg(long)]
    artwork: Option<PathBuf>,

    /// Image file to replay a YouTube hover preview with; give it more than
    /// once for previews with different images, taken in turn.
    #[arg(long)]
    hover: Vec<PathBuf>,

    /// Seconds from one hover preview to the next; at least 3, as each one
    /// lasts 2 seconds.
    #[arg(long, default_value = "3", value_parser = clap::value_parser!(u64).range(3..))]
    hover_every: u64,

    /// Milliseconds from a hover preview's title to its own Artwork; from 5
    /// (when it plays) to 1000.
    #[arg(long, default_value = "40", value_parser = clap::value_parser!(u64).range(5..=1000))]
    hover_artwork_after: u64,

    /// Volume level to start at, in percent.
    #[arg(long, default_value = "50", value_parser = percent)]
    volume: Percent,

    /// Report the Volume as muted.
    #[arg(long)]
    muted: bool,

    /// The computer's UTC offset in minutes, at most 18 hours either way.
    #[arg(long, default_value = "0", allow_negative_numbers = true, value_parser = utc_offset)]
    utc_offset: UtcOffset,

    /// Show the time in 12 hours with AM and PM.
    #[arg(long)]
    twelve_hour: bool,

    /// The Device's brightness in percent: 10 to 100 in steps of 5.
    #[arg(long, default_value = "100", value_parser = brightness)]
    brightness: Brightness,

    /// Turn dimming when idle on: dim after this many minutes (1 to 60) in
    /// which nothing plays and there is no input on the Device.
    #[arg(long, value_parser = dim_delay)]
    dim_after: Option<DimDelay>,

    /// The brightness to dim to, in percent: 10 to 100 in steps of 5, never
    /// above `--brightness`.
    #[arg(long, default_value = "20", value_parser = brightness)]
    dim_brightness: Brightness,

    /// Turn screen off when not Connected on: off after this many minutes
    /// (5 to 240) not Connected.
    #[arg(long, value_parser = screen_off_delay)]
    screen_off_after: Option<ScreenOffDelay>,
}

/// Reads a brightness in percent.
fn brightness(argument: &str) -> Result<Brightness, String> {
    let percent: u8 = argument.parse().map_err(|error| format!("{error}"))?;
    Brightness::new(percent).map_err(|error| error.to_string())
}

/// Reads a dim delay in minutes.
fn dim_delay(argument: &str) -> Result<DimDelay, String> {
    let minutes: u16 = argument.parse().map_err(|error| format!("{error}"))?;
    DimDelay::new(minutes).map_err(|error| error.to_string())
}

/// Reads a screen-off delay in minutes.
fn screen_off_delay(argument: &str) -> Result<ScreenOffDelay, String> {
    let minutes: u16 = argument.parse().map_err(|error| format!("{error}"))?;
    ScreenOffDelay::new(minutes).map_err(|error| error.to_string())
}

/// Reads a UTC offset in minutes.
fn utc_offset(argument: &str) -> Result<UtcOffset, String> {
    let minutes: i32 = argument.parse().map_err(|error| format!("{error}"))?;
    minutes
        .checked_mul(60)
        .ok_or_else(|| "too far from UTC".to_owned())
        .and_then(|seconds| UtcOffset::from_seconds(seconds).map_err(|error| error.to_string()))
}

/// The computer's real time on a [`FakeClock`], with dates written as in
/// English: `Tuesday, November 24`.
struct EnglishClock(FakeClock);

impl ComputerClock for EnglishClock {
    fn now(&self) -> LocalTime {
        self.0.now()
    }

    fn date_text(&self, day: i32) -> Option<String> {
        const WEEKDAYS: [&str; 7] = [
            "Sunday",
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
        ];
        const MONTHS: [&str; 12] = [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ];
        let date = CivilDate::from_day(day);
        let weekday = WEEKDAYS.get(usize::from(date.weekday))?;
        let month = MONTHS.get(usize::from(date.month).checked_sub(1)?)?;
        Some(format!("{weekday}, {month} {}", date.day))
    }
}

/// Reads a level from 0 to 100.
fn percent(argument: &str) -> Result<Percent, String> {
    let value: u8 = argument.parse().map_err(|error| format!("{error}"))?;
    Percent::try_from(value).map_err(|error| error.to_string())
}

/// Reads a playback rate such as `1.5`.
fn rate(argument: &str) -> Result<PlaybackRate, String> {
    let value: f64 = argument.parse().map_err(|error| format!("{error}"))?;
    PlaybackRate::from_f64(value).ok_or_else(|| "not above zero and at most 8".to_owned())
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let args = Args::parse();

    let artwork = match args.artwork.as_deref().map(read_artwork).transpose() {
        Ok(artwork) => artwork,
        Err(error) => {
            tracing::error!(%error, "cannot use the Artwork");
            return ExitCode::FAILURE;
        }
    };
    let hovers = match args.hover.iter().map(|path| read_artwork(path)).collect() {
        Ok(hovers) => hovers,
        Err(error) => {
            tracing::error!(%error, "cannot use the hover image");
            return ExitCode::FAILURE;
        }
    };
    let progress = match args.duration.filter(|&duration| duration > 0) {
        Some(duration) => {
            let duration = Duration::from_secs(duration);
            match protocol::Progress::new(
                Duration::from_secs(args.position),
                duration,
                args.rate,
                true,
            ) {
                Ok(taken) => Some(Progress {
                    taken,
                    at: Instant::now(),
                }),
                Err(error) => {
                    tracing::error!(%error, "not a song length");
                    return ExitCode::FAILURE;
                }
            }
        }
        None => None,
    };

    let media = FakeMediaSource::new();
    media.set(Some(NowPlaying {
        title: args.title,
        artist: args.artist.clone(),
        playback: if args.paused {
            PlaybackState::Paused
        } else {
            PlaybackState::Playing
        },
        artwork: artwork.clone(),
        progress,
    }));
    if !args.hover.is_empty() {
        tokio::spawn(hover_previews(
            media.clone(),
            args.artist,
            artwork,
            hovers,
            Hovers {
                every: Duration::from_secs(args.hover_every),
                artwork_after: Duration::from_millis(args.hover_artwork_after),
            },
        ));
    }

    let volume = FakeVolumeControl::new(Volume {
        level: args.volume,
        muted: args.muted,
    });

    let clock = FakeClock::new(SystemTime::now(), args.utc_offset);
    if args.twelve_hour {
        clock.set_hour_cycle(HourCycle::Twelve {
            am: "AM".to_owned(),
            pm: "PM".to_owned(),
        });
    }
    let clock = EnglishClock(clock);

    let defaults = DeviceSettings::default();
    let settings = DeviceSettings {
        brightness: args.brightness,
        dim_when_idle: DimWhenIdle {
            enabled: args.dim_after.is_some(),
            after: args.dim_after.unwrap_or(defaults.dim_when_idle.after),
            brightness: args.dim_brightness,
        },
        screen_off: ScreenOff {
            enabled: args.screen_off_after.is_some(),
            after: args.screen_off_after.unwrap_or(defaults.screen_off.after),
        },
    };

    // Logs each state it enters.
    let connection = Connection::new(args.device, settings);
    let link = FakeLinkWatcher::new(Link::Present);

    tokio::select! {
        never = connection.run(&link, &media, &volume, &clock) => match never {},
        _ = tokio::signal::ctrl_c() => ExitCode::SUCCESS,
    }
}

/// Why an image file is no Artwork.
#[derive(Debug, thiserror::Error)]
enum ArtworkFileError {
    #[error("cannot read {}: {source}", path.display())]
    Unreadable {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{} is no Artwork: {source}", path.display())]
    NotAnArtwork {
        path: PathBuf,
        source: UnreadableArtwork,
    },
}

/// The Artwork in the image file at `path`.
fn read_artwork(path: &Path) -> Result<Artwork, ArtworkFileError> {
    let encoded = std::fs::read(path).map_err(|source| ArtworkFileError::Unreadable {
        path: path.to_owned(),
        source,
    })?;
    Artwork::from_encoded(encoded).map_err(|source| ArtworkFileError::NotAnArtwork {
        path: path.to_owned(),
        source,
    })
}

/// When the hover previews come.
struct Hovers {
    /// From one hover preview to the next.
    every: Duration,
    /// From a hover preview's title to its own Artwork; at least the 5 ms
    /// to its playing.
    artwork_after: Duration,
}

/// Replays a YouTube hover preview as `hovers` says, each with the next of
/// `images`, starting from `artwork` as the Artwork shown.
async fn hover_previews(
    media: FakeMediaSource,
    artist: String,
    mut artwork: Option<Artwork>,
    images: Vec<Artwork>,
    hovers: Hovers,
) {
    let playing_after = Duration::from_millis(5);
    for (preview, image) in (1..).zip(images.into_iter().cycle()) {
        tokio::time::sleep(hovers.every - Duration::from_secs(2)).await;
        let title = format!("Hover preview {preview}");
        let report = |playback, artwork: &Option<Artwork>| {
            media.set(Some(NowPlaying {
                title: title.clone(),
                artist: artist.clone(),
                playback,
                artwork: artwork.clone(),
                progress: None,
            }));
        };
        tracing::info!(%title, "hover preview");
        report(PlaybackState::Paused, &artwork);
        tokio::time::sleep(playing_after).await;
        report(PlaybackState::Playing, &artwork);
        tokio::time::sleep(hovers.artwork_after - playing_after).await;
        artwork = Some(image);
        report(PlaybackState::Playing, &artwork);
        tokio::time::sleep(Duration::from_secs(2)).await;
        report(PlaybackState::Paused, &artwork);
    }
}
