//! The Windows [`UsbDevices`]: the USB devices the computer sees, from the
//! configuration manager (cfgmgr32).
//!
//! It lists device instances, not device interfaces, so a device without a
//! driver is seen too: a Car Thing in recovery mode on a computer that never
//! had a driver for it (Device Manager's Code 28) has a device instance, but
//! no enabled device interface, since a driver enables that only once it has
//! started the device. Nothing is opened: Windows already knows each device's
//! IDs (in its instance ID) and product string (its bus-reported
//! description).
//!
//! Event driven: Windows reports every device instance that is enumerated,
//! started or removed ([`cfgmgr::DeviceEvents`]); the follower only takes
//! that as a reason to list the USB devices again, once the events have
//! stopped for [`DEBOUNCE`] (or [`DEBOUNCE_CAP`] after the first, if they go
//! on), so a burst of events (a Car Thing that reconnects several times
//! during a Flash) costs one listing. It publishes the list if it changed.
//! A new watch starts before the listing that follows it, so a device that
//! arrives in between is not missed. A failed listing keeps the last list
//! and lists again on a timer ([`retry_delay`]). A watch that cannot start,
//! or ends, is started again on a timer of its own that grows while watches
//! keep failing without reporting anything. A Linux gadget that has not
//! reported its product string yet is listed again a few times
//! ([`UNDECIDED_RELISTS`]).
//!
//! [`cfgmgr`] is the only part that needs `unsafe`; [`devices_of`] holds the
//! mapping from instance IDs to [`UsbDevice`]s and [`Follower`] the schedule,
//! both tested without Windows.

mod cfgmgr;

use crate::retry::retry_delay;
use cfgmgr::CmError;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tray_core::usb::{CarThing, UsbDevice, UsbDevices, classify};

/// How long after the last USB event the devices are listed again.
const DEBOUNCE: Duration = Duration::from_millis(300);

/// The longest a burst of events puts the listing off, after its first event.
const DEBOUNCE_CAP: Duration = Duration::from_secs(2);

/// How often a Linux gadget without a product string is listed again, and
/// how long apart: Windows reads the string while it sets the device up.
const UNDECIDED_RELISTS: u32 = 5;
const UNDECIDED_DELAY: Duration = Duration::from_secs(1);

/// The USB devices the computer sees.
pub struct WindowsUsbDevices {
    /// Kept here so the channel stays open as long as the watcher lives.
    devices: Arc<watch::Sender<Vec<UsbDevice>>>,
    follower: JoinHandle<()>,
}

impl WindowsUsbDevices {
    /// Follows the USB devices. Must run inside a Tokio runtime. Never
    /// fails: what cannot be read is tried again, and until the first
    /// listing succeeds the list is empty.
    pub fn start() -> Self {
        let devices = Arc::new(watch::Sender::new(Vec::new()));
        let follower = Follower {
            tree: Cfgmgr,
            devices: Arc::clone(&devices),
        };
        Self {
            devices,
            follower: tokio::spawn(follower.run()),
        }
    }
}

impl Drop for WindowsUsbDevices {
    fn drop(&mut self) {
        // Dropping the follower drops the watch, which removes the
        // registration with Windows.
        self.follower.abort();
    }
}

impl UsbDevices for WindowsUsbDevices {
    fn devices(&self) -> watch::Receiver<Vec<UsbDevice>> {
        self.devices.subscribe()
    }
}

/// Why the devices could not be listed.
#[derive(Debug, thiserror::Error)]
enum ListError {
    #[error(transparent)]
    Cm(#[from] CmError),
    #[error("the listing did not finish: {0}")]
    Task(#[from] tokio::task::JoinError),
}

/// USB devices coming and going, as a watch reports them: each item stands
/// for one or more events. Ends when the watch ends.
struct Events {
    receiver: mpsc::Receiver<()>,
    /// Whether the watch has reported anything yet.
    delivered: bool,
    /// What keeps the watch alive (the registration with Windows).
    _watch: Box<dyn Send>,
}

impl Events {
    fn new(receiver: mpsc::Receiver<()>, watch: impl Send + 'static) -> Self {
        Self {
            receiver,
            delivered: false,
            _watch: Box::new(watch),
        }
    }

    async fn next(&mut self) -> Option<()> {
        let event = self.receiver.recv().await;
        self.delivered |= event.is_some();
        event
    }
}

/// What the follower needs from Windows: hearing of USB devices coming and
/// going, and listing them.
trait DeviceTree: Send + 'static {
    fn watch(&mut self) -> Result<Events, CmError>;
    fn list(&mut self) -> impl Future<Output = Result<Vec<UsbDevice>, ListError>> + Send;
}

/// The configuration manager's device tree.
struct Cfgmgr;

impl DeviceTree for Cfgmgr {
    fn watch(&mut self) -> Result<Events, CmError> {
        // One pending event is enough: it already says "list again".
        let (sender, receiver) = mpsc::channel(1);
        let registration = cfgmgr::DeviceEvents::register(sender)?;
        Ok(Events::new(receiver, registration))
    }

    async fn list(&mut self) -> Result<Vec<UsbDevice>, ListError> {
        // The configuration manager answers from the PnP service: a short
        // wait, but a blocking one.
        let listed = tokio::task::spawn_blocking(cfgmgr::usb_device_instances).await??;
        Ok(devices_of(
            listed
                .iter()
                .map(|(id, product)| (id.as_str(), product.as_deref())),
        ))
    }
}

/// The USB devices among `instances` (device instance IDs with their
/// product strings), in a fixed order so the same devices in another order
/// are the same list. Only whole devices count: the interfaces of a
/// composite device (`&MI_xx`) and root hubs are left out.
fn devices_of<'a>(
    instances: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
) -> Vec<UsbDevice> {
    let mut found: Vec<UsbDevice> = instances
        .into_iter()
        .filter_map(|(id, product)| {
            let (vendor_id, product_id) = vendor_and_product(id)?;
            Some(UsbDevice {
                vendor_id,
                product_id,
                product: product.map(str::to_owned),
            })
        })
        .collect();
    found.sort_by(|a, b| {
        (a.vendor_id, a.product_id, &a.product).cmp(&(b.vendor_id, b.product_id, &b.product))
    });
    found
}

/// The vendor and product IDs of a USB device's instance ID
/// (`USB\VID_1D6B&PID_0104\<instance>`); `None` for anything else.
fn vendor_and_product(instance_id: &str) -> Option<(u16, u16)> {
    let mut parts = instance_id.split('\\');
    let (_bus, device_id) = (parts.next()?, parts.next()?);
    let mut fields = device_id.split('&');
    let vendor = hex_field(fields.next()?, "VID_")?;
    let product = hex_field(fields.next()?, "PID_")?;
    // `&MI_xx` and the like: a part of a device, not the device.
    fields.next().is_none().then_some((vendor, product))
}

/// The four hex digits after `prefix` (any case).
fn hex_field(field: &str, prefix: &str) -> Option<u16> {
    let start = field.get(..prefix.len())?;
    let digits = field.get(prefix.len()..)?;
    if !start.eq_ignore_ascii_case(prefix) || digits.len() != 4 {
        return None;
    }
    u16::from_str_radix(digits, 16).ok()
}

/// How waiting for a change ended.
#[derive(Debug, PartialEq, Eq)]
enum Waited {
    /// USB devices came or went, and the burst is over.
    Changed,
    /// Time to list again without an event.
    Due,
    /// The watch ended.
    Ended,
}

/// Waits for a USB event (or for `due`), then until the events stop for
/// [`DEBOUNCE`], or [`DEBOUNCE_CAP`] after the first if they go on.
async fn wait_for_change(events: &mut Events, due: Option<Duration>) -> Waited {
    let first = match due {
        None => events.next().await,
        Some(delay) => match tokio::time::timeout(delay, events.next()).await {
            Ok(event) => event,
            Err(_elapsed) => return Waited::Due,
        },
    };
    if first.is_none() {
        return Waited::Ended;
    }
    let cap = Instant::now() + DEBOUNCE_CAP;
    loop {
        let now = Instant::now();
        if now >= cap {
            return Waited::Changed;
        }
        match tokio::time::timeout_at((now + DEBOUNCE).min(cap), events.next()).await {
            Ok(Some(())) => {}
            Ok(None) => return Waited::Ended,
            Err(_elapsed) => return Waited::Changed,
        }
    }
}

/// Lists the devices each time Windows reports one coming or going, and
/// publishes the list when it changed.
struct Follower<T> {
    tree: T,
    devices: Arc<watch::Sender<Vec<UsbDevice>>>,
}

impl<T: DeviceTree> Follower<T> {
    async fn run(mut self) {
        let mut list_failures: u32 = 0;
        // Watches in a row that could not start or ended before they
        // reported anything.
        let mut watch_failures: u32 = 0;
        let mut undecided_listings: u32 = 0;
        let mut events: Option<Events> = None;
        loop {
            // Watch before listing, so a device in between is not missed.
            if events.is_none() {
                match self.tree.watch() {
                    Ok(started) => events = Some(started),
                    Err(error) => {
                        watch_failures = watch_failures.saturating_add(1);
                        if watch_failures == 1 {
                            tracing::warn!(%error, "cannot hear of USB devices coming and going; retrying");
                        } else {
                            tracing::debug!(%error, watch_failures, "cannot hear of USB devices coming and going");
                        }
                    }
                }
            }
            match self.tree.list().await {
                Ok(devices) => {
                    if list_failures > 0 {
                        tracing::info!(list_failures, "listed the USB devices again");
                    }
                    list_failures = 0;
                    if classify(&devices) == Some(CarThing::Undecided) {
                        undecided_listings = undecided_listings.saturating_add(1);
                    } else {
                        undecided_listings = 0;
                    }
                    self.publish(devices);
                }
                Err(error) => {
                    list_failures = list_failures.saturating_add(1);
                    if list_failures == 1 {
                        tracing::warn!(%error, "cannot list the USB devices; keeping the last list and retrying");
                    } else {
                        tracing::debug!(%error, list_failures, "cannot list the USB devices");
                    }
                }
            }
            let undecided = (1..=UNDECIDED_RELISTS)
                .contains(&undecided_listings)
                .then_some(UNDECIDED_DELAY);
            let due = [retry_delay(list_failures), undecided]
                .into_iter()
                .flatten()
                .min();
            let Some(watching) = events.as_mut() else {
                // Without a watch only the timer lists again.
                let delay = retry_delay(watch_failures).unwrap_or(DEBOUNCE);
                tokio::time::sleep(due.map_or(delay, |due| due.min(delay))).await;
                continue;
            };
            let waited = wait_for_change(watching, due).await;
            if watching.delivered {
                watch_failures = 0;
            }
            if waited == Waited::Ended {
                events = None;
                watch_failures = watch_failures.saturating_add(1);
                if watch_failures == 1 {
                    tracing::warn!("the USB device watch ended; starting it again");
                } else {
                    tracing::debug!(watch_failures, "the USB device watch ended again");
                }
                // A watch that ends at once must not spin.
                tokio::time::sleep(retry_delay(watch_failures).unwrap_or(DEBOUNCE)).await;
            }
        }
    }

    fn publish(&self, devices: Vec<UsbDevice>) {
        self.devices.send_if_modified(|published| {
            if *published == devices {
                return false;
            }
            tracing::info!(
                devices = devices.len(),
                car_thing = ?classify(&devices),
                "the USB devices changed"
            );
            *published = devices;
            true
        });
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::sync::Mutex;

    const TINYTHING: (&str, Option<&str>) =
        (r"USB\VID_1D6B&PID_0104\5&2B3D0AE0&0&1", Some("TinyThing"));

    mod mapping {
        use super::*;

        #[test]
        fn an_instance_id_and_product_string_become_a_usb_device() {
            assert_eq!(
                devices_of([TINYTHING]),
                [UsbDevice::new(0x1d6b, 0x0104).with_product("TinyThing")]
            );
        }

        #[test]
        fn a_device_without_a_product_string_has_none() {
            assert_eq!(
                devices_of([(r"USB\VID_1B8E&PID_C003\6&1234&0&2", None)]),
                [UsbDevice::new(0x1b8e, 0xc003)]
            );
        }

        #[test]
        fn the_ids_are_read_in_any_case() {
            assert_eq!(
                devices_of([(r"usb\vid_1b8e&pid_c003\6&1234&0&2", None)]),
                [UsbDevice::new(0x1b8e, 0xc003)]
            );
        }

        #[test]
        fn interfaces_root_hubs_and_odd_ids_are_not_devices() {
            assert_eq!(
                devices_of([
                    (
                        r"USB\VID_1D6B&PID_0104&MI_00\6&3A8F&0&0000",
                        Some("TinyThing")
                    ),
                    (r"USB\ROOT_HUB30\4&1C2F&0&0", Some("USB Root Hub (USB 3.0)")),
                    (r"USB\VID_1D6B&PID_01\1", None),
                    (r"USB\VID_ZZZZ&PID_0104\1", None),
                    ("USB", None),
                ]),
                []
            );
        }

        #[test]
        fn no_devices_are_an_empty_list() {
            assert_eq!(devices_of([]), []);
        }

        #[test]
        fn the_same_devices_in_another_order_are_the_same_list() {
            let a = (r"USB\VID_1B8E&PID_C003\1", None);
            let b = (r"USB\VID_046D&PID_C52B\2", Some("USB Receiver"));
            assert_eq!(devices_of([a, b, TINYTHING]), devices_of([TINYTHING, a, b]));
        }

        #[test]
        fn the_mapped_devices_are_told_apart_by_the_core() {
            let devices = devices_of([
                (r"USB\VID_046D&PID_C52B\2", Some("USB Receiver")),
                TINYTHING,
            ]);
            assert_eq!(classify(&devices), Some(CarThing::TinyThing));
        }
    }

    /// What the fake device tree was asked, in order.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Call {
        Watch,
        List,
    }

    /// A device tree whose devices, failures and events the test sets.
    #[derive(Default)]
    struct Tree {
        devices: Vec<UsbDevice>,
        listing_fails: bool,
        watch_fails: bool,
        /// Watches end at once, without reporting anything.
        watch_ends: bool,
        events: Option<mpsc::Sender<()>>,
        calls: Vec<Call>,
    }

    #[derive(Clone, Default)]
    struct FakeTree(Arc<Mutex<Tree>>);

    impl FakeTree {
        fn with<R>(&self, change: impl FnOnce(&mut Tree) -> R) -> R {
            change(&mut self.0.lock().unwrap())
        }

        /// Windows reports some device coming or going.
        fn event(&self) {
            self.with(|tree| {
                if let Some(events) = &tree.events {
                    let _pending = events.try_send(());
                }
            });
        }

        /// The current watch ends.
        fn end_watch(&self) {
            self.with(|tree| tree.events = None);
        }

        fn calls(&self) -> Vec<Call> {
            self.with(|tree| tree.calls.clone())
        }

        fn count(&self, call: Call) -> usize {
            self.calls().iter().filter(|&&c| c == call).count()
        }
    }

    impl DeviceTree for FakeTree {
        fn watch(&mut self) -> Result<Events, CmError> {
            self.with(|tree| {
                tree.calls.push(Call::Watch);
                if tree.watch_fails {
                    return Err(CmError(13));
                }
                let (sender, receiver) = mpsc::channel(1);
                tree.events = (!tree.watch_ends).then_some(sender);
                Ok(Events::new(receiver, ()))
            })
        }

        async fn list(&mut self) -> Result<Vec<UsbDevice>, ListError> {
            self.with(|tree| {
                tree.calls.push(Call::List);
                if tree.listing_fails {
                    Err(ListError::Cm(CmError(3)))
                } else {
                    Ok(tree.devices.clone())
                }
            })
        }
    }

    fn recovery_mode() -> UsbDevice {
        UsbDevice::new(0x1b8e, 0xc003)
    }

    fn tinything() -> UsbDevice {
        UsbDevice::new(0x1d6b, 0x0104).with_product("TinyThing")
    }

    /// A follower of a fake tree, stopped when dropped.
    struct Following {
        tree: FakeTree,
        devices: watch::Receiver<Vec<UsbDevice>>,
        follower: JoinHandle<()>,
    }

    impl Drop for Following {
        fn drop(&mut self) {
            self.follower.abort();
        }
    }

    fn follow(tree: FakeTree) -> Following {
        let devices = Arc::new(watch::Sender::new(Vec::new()));
        let receiver = devices.subscribe();
        let follower = Follower {
            tree: tree.clone(),
            devices,
        };
        Following {
            tree,
            devices: receiver,
            follower: tokio::spawn(follower.run()),
        }
    }

    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    /// Lets `by` pass; the follower's timers fire in order meanwhile.
    async fn pass(by: Duration) {
        tokio::time::sleep(by).await;
        settle().await;
    }

    fn published(following: &Following) -> Vec<UsbDevice> {
        following.devices.borrow().clone()
    }

    /// A little more than the debounce time, so no timers tie.
    const AFTER_DEBOUNCE: Duration = Duration::from_millis(350);

    #[tokio::test(start_paused = true)]
    async fn the_watch_starts_before_the_first_listing() {
        let tree = FakeTree::default();
        tree.with(|tree| tree.devices = vec![tinything()]);
        let following = follow(tree);
        settle().await;
        assert_eq!(following.tree.calls(), [Call::Watch, Call::List]);
        assert_eq!(published(&following), [tinything()]);
    }

    #[tokio::test(start_paused = true)]
    async fn without_events_nothing_is_listed_again() {
        let following = follow(FakeTree::default());
        settle().await;
        pass(Duration::from_secs(60)).await;
        assert_eq!(following.tree.count(Call::List), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_burst_of_events_costs_one_listing_once_it_is_over() {
        let following = follow(FakeTree::default());
        settle().await;
        following
            .tree
            .with(|tree| tree.devices = vec![recovery_mode()]);
        for _ in 0..3 {
            following.tree.event();
            pass(Duration::from_millis(100)).await;
        }
        assert_eq!(following.tree.count(Call::List), 1);
        pass(AFTER_DEBOUNCE).await;
        assert_eq!(following.tree.count(Call::List), 2);
        assert_eq!(published(&following), [recovery_mode()]);
    }

    #[tokio::test(start_paused = true)]
    async fn events_that_go_on_still_list_within_the_cap() {
        let following = follow(FakeTree::default());
        settle().await;
        following
            .tree
            .with(|tree| tree.devices = vec![recovery_mode()]);
        // An event every 150 ms, never quiet for the debounce time.
        for _ in 0..15 {
            following.tree.event();
            pass(Duration::from_millis(150)).await;
        }
        // 2.25 s after the first event.
        assert_eq!(following.tree.count(Call::List), 2, "listed at the cap");
        assert_eq!(published(&following), [recovery_mode()]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_listing_keeps_the_last_list_and_is_retried_on_a_timer() {
        let tree = FakeTree::default();
        tree.with(|tree| tree.devices = vec![tinything()]);
        let following = follow(tree);
        settle().await;
        following.tree.with(|tree| tree.listing_fails = true);
        following.tree.event();
        pass(AFTER_DEBOUNCE).await;
        assert_eq!(following.tree.count(Call::List), 2);
        assert_eq!(published(&following), [tinything()]);
        // Retried without an event: after half a second, then a second.
        pass(Duration::from_millis(500)).await;
        assert_eq!(following.tree.count(Call::List), 3);
        following.tree.with(|tree| {
            tree.listing_fails = false;
            tree.devices = vec![recovery_mode()];
        });
        pass(Duration::from_secs(1)).await;
        assert_eq!(following.tree.count(Call::List), 4);
        assert_eq!(published(&following), [recovery_mode()]);
        // Then only events list again.
        pass(Duration::from_secs(30)).await;
        assert_eq!(following.tree.count(Call::List), 4);
    }

    #[tokio::test(start_paused = true)]
    async fn a_watch_that_ends_at_once_does_not_spin() {
        let tree = FakeTree::default();
        tree.with(|tree| tree.watch_ends = true);
        let following = follow(tree);
        pass(Duration::from_secs(10)).await;
        // Started again after 0.5, 1, 2 and 5 s: not every few hundred ms.
        let watches = following.tree.count(Call::Watch);
        assert!((4..=6).contains(&watches), "{watches} watches in 10 s");
    }

    #[tokio::test(start_paused = true)]
    async fn an_ended_watch_is_started_again_and_its_events_are_heard() {
        let following = follow(FakeTree::default());
        settle().await;
        following.tree.event();
        pass(AFTER_DEBOUNCE).await;
        following.tree.end_watch();
        pass(Duration::from_millis(600)).await;
        // A new watch, then a listing for what was missed meanwhile.
        assert_eq!(
            following.tree.calls(),
            [Call::Watch, Call::List, Call::List, Call::Watch, Call::List]
        );
        following
            .tree
            .with(|tree| tree.devices = vec![recovery_mode()]);
        following.tree.event();
        pass(AFTER_DEBOUNCE).await;
        assert_eq!(published(&following), [recovery_mode()]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_watch_that_cannot_start_is_tried_again_and_the_timer_lists_meanwhile() {
        let tree = FakeTree::default();
        tree.with(|tree| tree.watch_fails = true);
        let following = follow(tree);
        settle().await;
        assert_eq!(following.tree.calls(), [Call::Watch, Call::List]);
        following.tree.with(|tree| {
            tree.watch_fails = false;
            tree.devices = vec![recovery_mode()];
        });
        pass(Duration::from_millis(600)).await;
        assert_eq!(
            following.tree.calls(),
            [Call::Watch, Call::List, Call::Watch, Call::List]
        );
        assert_eq!(published(&following), [recovery_mode()]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_gadget_without_a_product_string_is_listed_again_a_few_times() {
        let tree = FakeTree::default();
        tree.with(|tree| tree.devices = vec![UsbDevice::new(0x1d6b, 0x0104)]);
        let following = follow(tree);
        settle().await;
        pass(Duration::from_secs(30)).await;
        let lists = following.tree.count(Call::List);
        assert_eq!(lists, 1 + UNDECIDED_RELISTS as usize);
    }

    #[tokio::test(start_paused = true)]
    async fn a_gadget_that_reports_its_product_string_is_decided_and_left_alone() {
        let tree = FakeTree::default();
        tree.with(|tree| tree.devices = vec![UsbDevice::new(0x1d6b, 0x0104)]);
        let following = follow(tree);
        settle().await;
        following.tree.with(|tree| tree.devices = vec![tinything()]);
        pass(UNDECIDED_DELAY + Duration::from_millis(100)).await;
        assert_eq!(published(&following), [tinything()]);
        pass(Duration::from_secs(30)).await;
        assert_eq!(following.tree.count(Call::List), 2);
    }
}
