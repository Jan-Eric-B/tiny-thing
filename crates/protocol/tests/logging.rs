//! Debug builds log every protocol message in readable form; release builds
//! never do. Artwork pixels are never logged, and a build that logs at info
//! never holds a title.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use protocol::local::{AppMessage, DaemonMessage};
use protocol::{
    Artwork, ArtworkId, CrashReport, DeviceMessage, Image, LogsPart, MessageReader, MessageWriter,
    NowPlaying, PlaybackState, Rgb, RgbPixels, TrayMessage,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fmt::Debug;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

/// What is logged on this thread (and so by a current-thread test), from
/// [`capture_logs`] until this is dropped.
struct LogCapture {
    text: Arc<Mutex<Vec<u8>>>,
    _guard: tracing::subscriber::DefaultGuard,
}

impl LogCapture {
    fn text(&self) -> String {
        let bytes = self.text.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// Captures what `directives` (the syntax of `RUST_LOG`) lets through.
fn capture_logs(directives: &str) -> LogCapture {
    let text = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::new(directives))
        .with_ansi(false)
        .without_time()
        .with_writer(Captured(Arc::clone(&text)))
        .finish();
    LogCapture {
        text,
        _guard: tracing::subscriber::set_default(subscriber),
    }
}

#[derive(Clone)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Captured {
    type Writer = Self;

    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

fn now_playing() -> NowPlaying {
    NowPlaying {
        title: "Teardrop".to_owned(),
        artist: "Massive Attack".to_owned(),
        playback: PlaybackState::Playing,
        artwork: Some(ArtworkId(7)),
        progress: None,
    }
}

fn image(width: u32, height: u32, colour: [u8; 3]) -> Image {
    Image::encode(&RgbPixels {
        width,
        height,
        rgb: colour.repeat((width * height) as usize),
    })
    .unwrap()
}

fn artwork() -> Artwork {
    Artwork::new(
        ArtworkId(4711),
        image(352, 198, [200, 31, 47]),
        image(800, 480, [20, 3, 4]),
        Rgb {
            r: 255,
            g: 140,
            b: 150,
        },
    )
    .unwrap()
}

/// `message` sent through one framed writer and read by one framed reader.
#[allow(dead_code, reason = "a release build has no test that sends")]
async fn send_and_receive<M>(message: &M)
where
    M: Serialize + DeserializeOwned + Debug,
{
    let (near, far) = tokio::io::duplex(1024 * 1024);
    let mut writer = MessageWriter::<_, M>::new(near);
    let mut reader = MessageReader::<_, M>::new(far);
    writer.send(message).await.unwrap();
    reader.recv().await.unwrap().unwrap();
}

#[cfg(debug_assertions)]
mod in_a_debug_build {
    use super::*;

    #[tokio::test]
    async fn every_message_sent_and_received_is_logged_readably() {
        let logs = capture_logs("protocol=debug");

        send_and_receive(&TrayMessage::NowPlaying(Some(now_playing()))).await;

        let text = logs.text();
        let sent = text.lines().filter(|line| line.contains("sent")).count();
        let received = text
            .lines()
            .filter(|line| line.contains("received"))
            .count();
        assert_eq!((sent, received), (1, 1), "one line each way in: {text}");
        assert!(text.contains("protocol"), "the target is protocol: {text}");
        assert!(text.contains("NowPlaying"), "the message by name: {text}");
        // Readable: the title and artist (dev builds only), not bytes.
        assert!(text.contains("Teardrop"), "{text}");
        assert!(text.contains("Massive Attack"), "{text}");
    }

    #[tokio::test]
    async fn every_kind_of_message_is_logged() {
        let logs = capture_logs("protocol=debug");

        send_and_receive(&TrayMessage::Heartbeat).await;
        send_and_receive(&DeviceMessage::Heartbeat).await;
        send_and_receive(&DaemonMessage::Connected(true)).await;
        send_and_receive(&AppMessage::Log("a line".to_owned())).await;

        let text = logs.text();
        for expected in ["Heartbeat", "Connected(true)", "Log(\"a line\")"] {
            assert!(text.contains(expected), "{expected} missing in: {text}");
        }
    }

    #[tokio::test]
    async fn an_artwork_message_never_logs_its_pixels() {
        let logs = capture_logs("protocol=debug");

        send_and_receive(&TrayMessage::Artwork(artwork())).await;

        let text = logs.text();
        assert!(text.contains("Artwork"), "{text}");
        assert!(text.contains("352x198"), "the size is logged: {text}");
        assert!(text.contains("800x480"), "{text}");
        assert!(
            text.len() < 1000,
            "a line about the Artwork is short, not its bytes: {} bytes",
            text.len()
        );
    }

    #[tokio::test]
    async fn the_devices_logs_are_logged_by_size_not_text() {
        let logs = capture_logs("protocol=debug");

        send_and_receive(&DeviceMessage::Logs(LogsPart::Text(
            "a secret line\n".repeat(4000),
        )))
        .await;
        send_and_receive(&DeviceMessage::Logs(LogsPart::Crash(
            CrashReport::new("crash-1.txt", "a secret panic").unwrap(),
        )))
        .await;

        let text = logs.text();
        assert!(text.contains("Text(56000 bytes)"), "{text}");
        assert!(
            text.contains("CrashReport(crash-1.txt, 14 bytes)"),
            "{text}"
        );
        assert!(!text.contains("secret"), "{text}");
    }

    #[tokio::test]
    async fn nothing_is_logged_at_info() {
        let logs = capture_logs("info");

        send_and_receive(&TrayMessage::NowPlaying(Some(now_playing()))).await;

        assert_eq!(logs.text(), "");
    }
}

#[cfg(not(debug_assertions))]
mod in_a_release_build {
    use super::*;

    #[tokio::test]
    async fn no_message_is_logged_even_when_asked_for() {
        let logs = capture_logs("trace");

        send_and_receive(&TrayMessage::NowPlaying(Some(now_playing()))).await;

        assert_eq!(logs.text(), "");
    }
}

#[test]
fn an_artworks_debug_form_holds_the_id_and_the_sizes_only() {
    let text = format!("{:?}", artwork());

    assert!(text.contains("4711"), "{text}");
    assert!(text.contains("352x198"), "{text}");
    assert!(text.contains("800x480"), "{text}");
    assert!(text.len() < 200, "{text}");
}

#[test]
fn the_debug_form_of_a_message_with_artwork_holds_no_pixels_either() {
    let text = format!("{:?}", DaemonMessage::Artwork(artwork()));

    assert!(text.len() < 300, "{text}");
}
