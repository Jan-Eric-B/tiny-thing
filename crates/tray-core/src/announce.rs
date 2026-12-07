//! Announcing guidance with a notification, once and not again and again.

mod fake;

pub use fake::FakeNotifier;

use crate::guidance::{Guidance, GuidanceKind};
use crate::usb::CarThing;
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// How long after announcing a kind of guidance it is not announced again.
pub const QUIET_PERIOD: Duration = Duration::from_secs(300);

/// Shows a notification to the user, behind an interface so the Tray core
/// runs without a real operating system. Each platform implements it, and the
/// words are its own: the Tray core only says which kind of guidance to
/// announce.
pub trait Notifier: Send + Sync + 'static {
    fn announce(&self, kind: GuidanceKind);
}

/// Announces the guidance the settled Car Thing calls for
/// ([`Guidance::for_car_thing`]) through a [`Notifier`]: once per change of
/// its kind (nothing to something, or one kind to another), not again for
/// the same kind within the [`QUIET_PERIOD`], and not when the guidance
/// clears.
///
/// Announces until it is dropped or the Car Thing's source is gone.
pub struct Announcer {
    task: JoinHandle<()>,
}

impl Announcer {
    pub fn start(
        mut car_thing: watch::Receiver<Option<CarThing>>,
        notifier: impl Notifier,
    ) -> Self {
        let task = tokio::spawn(async move {
            let mut shown: Option<GuidanceKind> = None;
            let mut announced: HashMap<GuidanceKind, Instant> = HashMap::new();
            loop {
                let now_shown = car_thing
                    .borrow_and_update()
                    .and_then(Guidance::for_car_thing)
                    .map(|guidance| guidance.kind());
                if now_shown != shown {
                    shown = now_shown;
                    if let Some(kind) = now_shown {
                        let now = Instant::now();
                        let quiet = announced
                            .get(&kind)
                            .is_some_and(|at| now.duration_since(*at) < QUIET_PERIOD);
                        if !quiet {
                            announced.insert(kind, now);
                            notifier.announce(kind);
                        }
                    }
                }
                if car_thing.changed().await.is_err() {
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
