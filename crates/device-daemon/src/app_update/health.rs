//! What the Device daemon sees of the Device app's health: its links on the
//! local socket and what each says about itself. The trial of an App update
//! follows it ([`Trial`](super::trial::Trial)), and so does an OS update's
//! Confirm.

use protocol::SoftwareVersion;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::broadcast;

/// How many events may wait for a slow follower before the oldest are
/// dropped. A link makes four.
const EVENT_QUEUE: usize = 64;

/// One Device app link on the local socket, unique while the Device daemon
/// runs; a link opened later has a greater one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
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

impl LinkEvent {
    /// The link it happened on.
    #[must_use]
    pub fn link(&self) -> LinkId {
        match self {
            Self::Opened(id) | Self::Version(id, _) | Self::Drawn(id) | Self::Ended(id) => *id,
        }
    }
}

/// The newest Device app link, as far as it got: what a follower that
/// starts late has missed of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CurrentLink {
    pub id: LinkId,
    /// The version it reported, if it did.
    pub version: Option<SoftwareVersion>,
    /// It said it has drawn.
    pub drawn: bool,
}

/// The feed of [`LinkEvent`]s: the local socket publishes, followers
/// subscribe.
#[derive(Debug, Clone)]
pub struct AppHealth {
    events: broadcast::Sender<LinkEvent>,
    /// The newest link while it lasts. Its lock is held while an event is
    /// published, so [`follow`](Self::follow) sees each event either in it
    /// or in its receiver, never in both or neither.
    current: Arc<Mutex<Option<CurrentLink>>>,
    next_id: Arc<AtomicU64>,
}

impl Default for AppHealth {
    fn default() -> Self {
        Self {
            events: broadcast::Sender::new(EVENT_QUEUE),
            current: Arc::default(),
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

    /// The newest link as it stands now, if one is open, and every event
    /// after that.
    #[must_use]
    pub fn follow(&self) -> (Option<CurrentLink>, broadcast::Receiver<LinkEvent>) {
        let current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        (*current, self.events.subscribe())
    }

    /// The id the next link gets: every link opened from now on has it or
    /// a greater one, every link opened before a smaller one.
    #[must_use]
    pub fn next_link(&self) -> LinkId {
        LinkId(self.next_id.load(Ordering::Relaxed))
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
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        match (&event, current.as_mut()) {
            (LinkEvent::Opened(id), _) => {
                *current = Some(CurrentLink {
                    id: *id,
                    version: None,
                    drawn: false,
                });
            }
            (LinkEvent::Version(id, version), Some(link)) if link.id == *id => {
                link.version = Some(*version);
            }
            (LinkEvent::Drawn(id), Some(link)) if link.id == *id => link.drawn = true,
            (LinkEvent::Ended(id), Some(link)) if link.id == *id => *current = None,
            _ => {}
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    const VERSION: SoftwareVersion = SoftwareVersion::new(0, 9, 0);

    #[test]
    fn a_follower_sees_the_newest_link_as_far_as_it_got() {
        let health = AppHealth::default();
        assert_eq!(health.follow().0, None);
        let old = health.opened();
        let new = health.opened();
        new.publish(LinkEvent::Version(new.id(), VERSION));
        new.publish(LinkEvent::Drawn(new.id()));
        // The replaced link's events do not touch the newest one.
        old.publish(LinkEvent::Version(old.id(), SoftwareVersion::new(0, 1, 0)));
        drop(old);

        assert_eq!(
            health.follow().0,
            Some(CurrentLink {
                id: new.id(),
                version: Some(VERSION),
                drawn: true,
            })
        );
        drop(new);
        assert_eq!(health.follow().0, None);
    }

    #[test]
    fn a_follower_gets_every_event_after_the_link_it_was_given() {
        let health = AppHealth::default();
        let link = health.opened();
        link.publish(LinkEvent::Version(link.id(), VERSION));

        let (current, mut events) = health.follow();
        link.publish(LinkEvent::Drawn(link.id()));

        assert_eq!(
            current.map(|link| (link.version, link.drawn)),
            Some((Some(VERSION), false))
        );
        assert_eq!(events.try_recv(), Ok(LinkEvent::Drawn(link.id())));
        assert!(events.try_recv().is_err());
    }
}
