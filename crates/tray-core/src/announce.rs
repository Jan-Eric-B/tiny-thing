//! Announcing guidance with a notification, once and not again and again.

mod fake;

pub use fake::{FakeNotifier, Notification};

use crate::guidance::{Guidance, GuidanceKind};
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// How long after announcing a kind of guidance it is not announced again.
pub const QUIET_PERIOD: Duration = Duration::from_secs(300);

/// Shows a notification to the user, behind an interface so the Tray core
/// runs without a real operating system. Each platform implements it.
pub trait Notifier: Send + Sync + 'static {
    fn notify(&self, title: &str, body: &str);
}

/// Announces guidance through a [`Notifier`]: once per change of its kind
/// (nothing to something, or one kind to another), not again for the same
/// kind within the [`QUIET_PERIOD`], and not when the guidance clears.
///
/// Announces until it is dropped or the guidance source is gone.
pub struct Announcer {
    task: JoinHandle<()>,
}

impl Announcer {
    pub fn start(mut guidance: watch::Receiver<Option<Guidance>>, notifier: impl Notifier) -> Self {
        let task = tokio::spawn(async move {
            let mut shown: Option<GuidanceKind> = None;
            let mut announced: HashMap<GuidanceKind, Instant> = HashMap::new();
            loop {
                let now_shown = guidance.borrow_and_update().as_ref().map(Guidance::kind);
                if now_shown != shown {
                    shown = now_shown;
                    if let Some(kind) = now_shown {
                        let now = Instant::now();
                        let quiet = announced
                            .get(&kind)
                            .is_some_and(|at| now.duration_since(*at) < QUIET_PERIOD);
                        if !quiet {
                            announced.insert(kind, now);
                            let (title, body) = words(kind);
                            notifier.notify(title, body);
                        }
                    }
                }
                if guidance.changed().await.is_err() {
                    break;
                }
            }
        });
        Self { task }
    }
}

impl Drop for Announcer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The notification of a kind of guidance. Short: the Tray app's window and
/// tooltip carry the details.
fn words(kind: GuidanceKind) -> (&'static str, &'static str) {
    match kind {
        GuidanceKind::EnterRecoveryMode => (
            "Car Thing found",
            "It runs other firmware. Open TinyThing to put it into recovery mode.",
        ),
        GuidanceKind::Flash => (
            "Car Thing in recovery mode",
            "Open TinyThing to see how to flash it.",
        ),
    }
}
