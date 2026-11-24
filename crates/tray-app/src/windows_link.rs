//! The Windows [`LinkWatcher`]: whether the computer has a network interface
//! on the Device's USB network.
//!
//! The Device's USB network shows up on the computer as a network interface
//! that gets an address in the Device's subnet; unplugging the Device takes
//! the interface and its address away. So the link is there while one of the
//! computer's IP addresses is in the same subnet as the Device's
//! ([`subnet::link_to`]).
//!
//! Event driven: Windows calls back whenever a unicast IP address is added,
//! removed or changes ([`ip_helper::AddressChanges`]); the callback only
//! wakes the follower, which then reads the addresses once and publishes the
//! link if it changed. Nothing polls while that works. A failed read keeps
//! the last link and reads again on a timer ([`retry_delay`]).
//!
//! The Simulator is reached over loopback, which is always there: for a
//! loopback Device address the link is always present and nothing is
//! followed. When Windows cannot report address changes at all, the link
//! counts as always present too, so the Tray core keeps trying to connect
//! rather than waiting for a link it would never hear about.
//!
//! [`ip_helper`] is the only part that needs `unsafe`; [`subnet`] holds the
//! rule, tested without Windows.

mod ip_helper;
mod subnet;

use crate::retry::retry_delay;
use ip_helper::AddressChanges;
use std::net::IpAddr;
use std::sync::Arc;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tray_core::link::{Link, LinkWatcher};

/// Whether the computer has a network interface on the Device's USB network.
pub struct WindowsLinkWatcher {
    /// Kept here so the channel stays open as long as the watcher lives.
    link: Arc<watch::Sender<Link>>,
    /// `None` when the link is always present.
    follower: Option<JoinHandle<()>>,
}

impl WindowsLinkWatcher {
    /// Follows the link to the Device at `device`. Must run inside a Tokio
    /// runtime. Never fails: when the link cannot be followed, it counts as
    /// always present.
    pub fn start(device: IpAddr) -> Self {
        if device.is_loopback() {
            tracing::info!(%device, "the Device is the Simulator: the link is always present");
            return Self::always_present();
        }
        let woken = Arc::new(Notify::new());
        let changes = match AddressChanges::register(Arc::clone(&woken)) {
            Ok(changes) => changes,
            Err(error) => {
                tracing::warn!(%error, "cannot follow network address changes; the link counts as always present");
                return Self::always_present();
            }
        };
        // Read after registering, so a change in between is not missed: it
        // wakes the follower, which reads again.
        let first = match ip_helper::local_addresses() {
            Ok(addresses) => subnet::link_to(device, &addresses),
            Err(error) => {
                tracing::warn!(%error, "cannot read the network addresses; the link counts as present until they can be read");
                Link::Present
            }
        };
        tracing::info!(%device, link = ?first, "following the link to the Device");
        let link = Arc::new(watch::Sender::new(first));
        let follower = Follower {
            device,
            woken,
            _changes: changes,
            link: Arc::clone(&link),
        };
        Self {
            link,
            follower: Some(tokio::spawn(follower.run())),
        }
    }

    fn always_present() -> Self {
        Self {
            link: Arc::new(watch::Sender::new(Link::Present)),
            follower: None,
        }
    }

    /// Stops following and waits until the registration with Windows is
    /// removed. Dropping the watcher stops following too, but without
    /// waiting.
    pub async fn stop(mut self) {
        if let Some(follower) = self.follower.take() {
            follower.abort();
            // The follower never ends on its own, so this only reports the
            // abort.
            let _cancelled = follower.await;
        }
    }
}

impl Drop for WindowsLinkWatcher {
    fn drop(&mut self) {
        // Dropping the follower removes the registration.
        if let Some(follower) = &self.follower {
            follower.abort();
        }
    }
}

impl LinkWatcher for WindowsLinkWatcher {
    fn link(&self) -> watch::Receiver<Link> {
        self.link.subscribe()
    }
}

/// Reads the addresses each time Windows reports a change, and publishes
/// the link when it changed.
struct Follower {
    device: IpAddr,
    woken: Arc<Notify>,
    _changes: AddressChanges,
    link: Arc<watch::Sender<Link>>,
}

impl Follower {
    async fn run(self) {
        let mut failures: u32 = 0;
        loop {
            match retry_delay(failures) {
                None => self.woken.notified().await,
                Some(delay) => tokio::select! {
                    () = self.woken.notified() => {}
                    () = tokio::time::sleep(delay) => {}
                },
            }
            match ip_helper::local_addresses() {
                Ok(addresses) => {
                    if failures > 0 {
                        tracing::info!(failures, "read the network addresses again");
                        failures = 0;
                    }
                    self.publish(subnet::link_to(self.device, &addresses));
                }
                Err(error) => {
                    failures = failures.saturating_add(1);
                    if failures == 1 {
                        tracing::warn!(%error, "cannot read the network addresses; retrying");
                    } else {
                        tracing::debug!(%error, failures, "cannot read the network addresses");
                    }
                }
            }
        }
    }

    fn publish(&self, link: Link) {
        self.link.send_if_modified(|published| {
            if *published == link {
                return false;
            }
            match link {
                Link::Present => tracing::info!("the Device's USB network appeared"),
                Link::Absent => tracing::info!("the Device's USB network is gone"),
            }
            *published = link;
            true
        });
    }
}
