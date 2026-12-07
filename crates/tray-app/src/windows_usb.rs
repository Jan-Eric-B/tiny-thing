//! The Windows [`UsbDevices`]: the USB devices the computer sees, from `nusb`.
//!
//! Reading the list needs no driver on the devices, and nothing is opened:
//! Windows already knows each device's IDs and product string.
//!
//! Event driven: Windows tells `nusb` about every USB device that comes or
//! goes ([`nusb::watch_devices`]); the follower only takes that as a reason to
//! list the devices again, after a short pause so a burst of events (a device
//! that reconnects several times, as a Car Thing in recovery mode does during
//! a Flash) costs one listing, and publishes the list if it changed. The watch
//! starts before the first listing, so a device that arrives in between is not
//! missed. A failed listing keeps the last list and lists again on a timer
//! ([`retry_delay`]); so does a watch that cannot start or has ended.
//!
//! No `unsafe` here: `nusb` has it. [`devices_of`] holds the mapping from what
//! `nusb` reports to [`UsbDevice`], tested without Windows.

use crate::retry::retry_delay;
use futures_util::StreamExt;
use nusb::DeviceInfo;
use nusb::hotplug::HotplugWatch;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tray_core::usb::{UsbDevice, UsbDevices, classify};

/// How long after the last USB event the devices are listed again.
const DEBOUNCE: Duration = Duration::from_millis(300);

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
        // Watch before the first listing, so a device in between is not
        // missed: its event makes the follower list again.
        let watch = nusb::watch_devices();
        let devices = Arc::new(watch::Sender::new(Vec::new()));
        let follower = Follower {
            devices: Arc::clone(&devices),
        };
        Self {
            devices,
            follower: tokio::spawn(follower.run(watch)),
        }
    }
}

impl Drop for WindowsUsbDevices {
    fn drop(&mut self) {
        // Dropping the follower drops the watch, which Windows is told of.
        self.follower.abort();
    }
}

impl UsbDevices for WindowsUsbDevices {
    fn devices(&self) -> watch::Receiver<Vec<UsbDevice>> {
        self.devices.subscribe()
    }
}

/// `devices` as [`UsbDevice`]s, in a fixed order so the same devices in
/// another order are the same list.
fn devices_of<'a>(
    devices: impl IntoIterator<Item = (u16, u16, Option<&'a str>)>,
) -> Vec<UsbDevice> {
    let mut found: Vec<UsbDevice> = devices
        .into_iter()
        .map(|(vendor_id, product_id, product)| UsbDevice {
            vendor_id,
            product_id,
            product: product.map(str::to_owned),
        })
        .collect();
    found.sort_by(|a, b| {
        (a.vendor_id, a.product_id, &a.product).cmp(&(b.vendor_id, b.product_id, &b.product))
    });
    found
}

/// The devices `nusb` lists now.
async fn list() -> Result<Vec<UsbDevice>, nusb::Error> {
    let listed: Vec<DeviceInfo> = nusb::list_devices().await?.collect();
    Ok(devices_of(listed.iter().map(|d| {
        (d.vendor_id(), d.product_id(), d.product_string())
    })))
}

/// Waits for a USB event (or for `retry`, while listing fails), then until
/// the events have stopped for [`DEBOUNCE`]. False when the watch has ended.
async fn wait_for_change(events: &mut HotplugWatch, retry: Option<Duration>) -> bool {
    let first = match retry {
        None => events.next().await,
        Some(delay) => match tokio::time::timeout(delay, events.next()).await {
            Ok(event) => event,
            // Time to try listing again.
            Err(_elapsed) => return true,
        },
    };
    if first.is_none() {
        return ended().await;
    }
    // Quiet for the debounce time means the burst is over.
    loop {
        match tokio::time::timeout(DEBOUNCE, events.next()).await {
            Ok(Some(_event)) => {}
            Ok(None) => return ended().await,
            Err(_elapsed) => return true,
        }
    }
}

/// The watch ended: the follower starts another, after a pause that keeps a
/// watch that ends at once from spinning.
async fn ended() -> bool {
    tracing::warn!("the USB device watch ended; starting it again");
    tokio::time::sleep(DEBOUNCE).await;
    false
}

/// Lists the devices each time Windows reports one coming or going, and
/// publishes the list when it changed.
struct Follower {
    devices: Arc<watch::Sender<Vec<UsbDevice>>>,
}

impl Follower {
    async fn run(self, first_watch: Result<HotplugWatch, nusb::Error>) {
        let mut failures: u32 = 0;
        let mut watch_failures: u32 = 0;
        let mut watch: Option<HotplugWatch> = None;
        let mut starting = Some(first_watch);
        loop {
            // Watch before listing, so a device in between is not missed.
            if watch.is_none() {
                match starting.take().unwrap_or_else(nusb::watch_devices) {
                    Ok(started) => {
                        watch = Some(started);
                        watch_failures = 0;
                    }
                    Err(error) => {
                        watch_failures = watch_failures.saturating_add(1);
                        if watch_failures == 1 {
                            tracing::warn!(%error, "cannot follow USB devices coming and going; retrying");
                        } else {
                            tracing::debug!(%error, watch_failures, "cannot follow USB devices coming and going");
                        }
                    }
                }
            }
            match list().await {
                Ok(devices) => {
                    if failures > 0 {
                        tracing::info!(failures, "listed the USB devices again");
                    }
                    self.publish(devices);
                    failures = 0;
                }
                Err(error) => {
                    failures = failures.saturating_add(1);
                    if failures == 1 {
                        tracing::warn!(%error, "cannot list the USB devices; retrying");
                    } else {
                        tracing::debug!(%error, failures, "cannot list the USB devices");
                    }
                }
            }
            match watch.as_mut() {
                Some(events) => {
                    if !wait_for_change(events, retry_delay(failures)).await {
                        watch = None;
                    }
                }
                // Without a watch only the timer tries again.
                None => {
                    let delay = retry_delay(watch_failures).unwrap_or(DEBOUNCE);
                    tokio::time::sleep(delay).await;
                }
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
    use super::*;

    #[test]
    fn nusbs_ids_and_product_string_become_a_usb_device() {
        assert_eq!(
            devices_of([(0x1d6b, 0x0104, Some("TinyThing"))]),
            [UsbDevice::new(0x1d6b, 0x0104).with_product("TinyThing")]
        );
    }

    #[test]
    fn a_device_without_a_product_string_has_none() {
        assert_eq!(
            devices_of([(0x1b8e, 0xc003, None)]),
            [UsbDevice::new(0x1b8e, 0xc003)]
        );
    }

    #[test]
    fn no_devices_are_an_empty_list() {
        assert_eq!(devices_of([]), []);
    }

    #[test]
    fn the_same_devices_in_another_order_are_the_same_list() {
        let a = (0x1b8e, 0xc003, None);
        let b = (0x046d, 0xc52b, Some("USB Receiver"));
        let c = (0x1d6b, 0x0104, Some("TinyThing"));
        assert_eq!(devices_of([a, b, c]), devices_of([c, a, b]));
    }

    #[test]
    fn the_mapped_devices_are_told_apart_by_the_core() {
        use tray_core::usb::CarThing;
        let devices = devices_of([
            (0x046d, 0xc52b, Some("USB Receiver")),
            (0x1d6b, 0x0104, Some("TinyThing")),
        ]);
        assert_eq!(classify(&devices), Some(CarThing::TinyThing));
    }
}
