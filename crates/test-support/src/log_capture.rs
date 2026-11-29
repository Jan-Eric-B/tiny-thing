//! A capture of what the code under test logs, for tests that check what
//! does (and does not) get logged.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use tracing::subscriber::DefaultGuard;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

/// What is logged on this thread, from [`capture_logs`] until this is dropped.
///
/// The subscriber is the thread's, so a test that captures runs on one thread
/// (`#[tokio::test]` does); logs from other threads are not captured.
#[derive(Debug)]
pub struct LogCapture {
    text: Arc<Mutex<Vec<u8>>>,
    _guard: DefaultGuard,
}

impl LogCapture {
    /// Everything captured so far, one event per line without time or colors.
    pub fn text(&self) -> String {
        let bytes = self.text.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// Captures what is logged on this thread that `directives` lets through, in
/// the syntax of `RUST_LOG` (`"info"`, `"protocol=debug"`).
pub fn capture_logs(directives: &str) -> LogCapture {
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

#[derive(Debug, Clone)]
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
