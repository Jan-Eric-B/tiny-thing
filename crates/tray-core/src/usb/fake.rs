use super::{UsbDevice, UsbDevices};
use std::sync::Arc;
use tokio::sync::watch;

/// A [`UsbDevices`] whose list is set by hand, for tests.
///
/// Clones share the same list.
#[derive(Debug, Clone, Default)]
pub struct FakeUsbDevices {
    devices: Arc<watch::Sender<Vec<UsbDevice>>>,
}

impl FakeUsbDevices {
    pub fn new() -> Self {
        Self::default()
    }

    /// Lists `device` as the operating system would when it is plugged in.
    pub fn plug(&self, device: UsbDevice) {
        self.devices.send_modify(|devices| devices.push(device));
    }

    /// Takes every device with these IDs off the list.
    pub fn unplug(&self, vendor_id: u16, product_id: u16) {
        self.devices.send_modify(|devices| {
            devices.retain(|d| (d.vendor_id, d.product_id) != (vendor_id, product_id));
        });
    }

    /// Replaces the whole list.
    pub fn set(&self, devices: Vec<UsbDevice>) {
        self.devices.send_replace(devices);
    }
}

impl UsbDevices for FakeUsbDevices {
    fn devices(&self) -> watch::Receiver<Vec<UsbDevice>> {
        self.devices.subscribe()
    }
}
