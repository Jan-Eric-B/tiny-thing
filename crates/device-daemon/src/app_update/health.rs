//! What the Device daemon sees of the Device app's health: its links on the
//! local socket and what each says about itself. The trial of an App update
//! follows it ([`Trial`](super::trial::Trial)); ticket 14's Confirm can follow it the
//! same way.

use protocol::SoftwareVersion;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::broadcast;

/// How many events may wait for a slow follower before the oldest are
/// dropped. A link makes four.
const EVENT_QUEUE: usize = 64;

/// One Device app link on the local socket, unique while the Device daemon
/// runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LinkId(pub u64);

/// Something that happened on a Device app link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkEvent {
    /// A Device app connected.
    Opened(LinkId),
    /// It reported its version.
    Version(LinkId, SoftwareVersion),
    /// It has drawn its first frame.
    Drawn(LinkId),
    /// The link ended, however (closed, failed, replaced by a newer one).
    Ended(LinkId),
}

/// The feed of [`LinkEvent`]s: the local socket publishes, followers
/// subscribe.
#[derive(Debug, Clone)]
pub struct AppHealth {
    events: broadcast::Sender<LinkEvent>,
    next_id: Arc<AtomicU64>,
}

impl Default for AppHealth {
    fn default() -> Self {
        Self {
            events: broadcast::Sender::new(EVENT_QUEUE),
            next_id: Arc::default(),
        }
    }
}

impl AppHealth {
    /// Every event from now on.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<LinkEvent> {
        self.events.subscribe()
    }

    /// A new link: its id, after publishing that it opened. The returned
    /// guard publishes its end when dropped.
    pub(crate) fn opened(&self) -> LinkGuard {
        let id = LinkId(self.next_id.fetch_add(1, Ordering::Relaxed));
        self.publish(LinkEvent::Opened(id));
        LinkGuard {
            health: self.clone(),
            id,
        }
    }

    pub(crate) fn publish(&self, event: LinkEvent) {
        // Nobody following is fine.
        let _ = self.events.send(event);
    }
}

/// A Device app link, published as ended when dropped.
#[derive(Debug)]
pub(crate) struct LinkGuard {
    health: AppHealth,
    id: LinkId,
}

impl LinkGuard {
    pub(crate) fn id(&self) -> LinkId {
        self.id
    }

    pub(crate) fn publish(&self, event: LinkEvent) {
        self.health.publish(event);
    }
}

impl Drop for LinkGuard {
    fn drop(&mut self) {
        self.health.publish(LinkEvent::Ended(self.id));
    }
}
