use super::{Link, LinkWatcher};
use std::sync::Arc;
use tokio::sync::watch;

/// A [`LinkWatcher`] whose link is set by hand, for tests and for running
/// the Tray core against the Simulator, whose link is always there.
///
/// Clones share the same link.
#[derive(Debug, Clone)]
pub struct FakeLinkWatcher {
    link: Arc<watch::Sender<Link>>,
}

impl FakeLinkWatcher {
    pub fn new(link: Link) -> Self {
        Self {
            link: Arc::new(watch::Sender::new(link)),
        }
    }

    /// Reports `link` as the operating system would when the USB network
    /// to the Device appears or disappears.
    pub fn set(&self, link: Link) {
        self.link.send_replace(link);
    }
}

impl LinkWatcher for FakeLinkWatcher {
    fn link(&self) -> watch::Receiver<Link> {
        self.link.subscribe()
    }
}
