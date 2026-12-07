//! The USB devices the computer sees, and which state of a Car Thing they show.

mod fake;

pub use fake::FakeUsbDevices;

use tokio::sync::watch;

/// The USB product string a TinyThing Device reports (the distro's
/// `SUPERBIRD_USB_GADGET_PRODUCT`); its vendor and product IDs alone are
/// those of any Linux gadget.
pub const TINYTHING_PRODUCT: &str = "TinyThing";

/// One USB device as the operating system lists it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UsbDevice {
    pub vendor_id: u16,
    pub product_id: u16,
    /// The product string, when the device has reported one yet.
    pub product: Option<String>,
}

impl UsbDevice {
    pub fn new(vendor_id: u16, product_id: u16) -> Self {
        Self {
            vendor_id,
            product_id,
            product: None,
        }
    }

    /// The same device with its product string reported.
    #[must_use]
    pub fn with_product(mut self, product: &str) -> Self {
        self.product = Some(product.to_owned());
        self
    }
}

/// Lists the USB devices and notices them appearing and disappearing, behind
/// an interface so the Tray core runs without a real operating system. Each
/// platform implements it.
pub trait UsbDevices: Send + Sync {
    /// The devices as they change: the receiver always holds the latest list.
    ///
    /// The channel stays open for as long as the `UsbDevices` lives.
    fn devices(&self) -> watch::Receiver<Vec<UsbDevice>>;
}

/// The state a plugged-in Car Thing is in, told from its USB identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CarThing {
    /// Running some other firmware than TinyThing's.
    OldFirmware(OldFirmware),
    /// In its USB recovery mode, ready to be flashed.
    RecoveryMode,
    /// Running TinyThing's firmware.
    TinyThing,
    /// A Linux USB gadget that has not reported its product string yet: a
    /// TinyThing or other firmware, not known yet.
    Undecided,
}

/// Which other firmware a Car Thing runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OldFirmware {
    /// Thing Labs / DeskThing firmware (RNDIS and ADB).
    ThingLabs,
    /// The ADB gadget of superbird-tool.
    AdbGadget,
    /// Another yocto-superbird image.
    OtherLinux,
}

/// The Car Thing among `devices`, if one is there. With several, a Car Thing
/// in recovery mode wins over a TinyThing, which wins over old firmware,
/// which wins over a Linux gadget that has not reported its product string
/// yet ([`CarThing::Undecided`]).
pub fn classify(devices: &[UsbDevice]) -> Option<CarThing> {
    let mut best: Option<CarThing> = None;
    for found in devices.iter().filter_map(identify) {
        if best.is_none_or(|b| rank(found) > rank(b)) {
            best = Some(found);
        }
    }
    best
}

/// How a Car Thing in this state outweighs one in another, when both are
/// plugged in.
fn rank(car_thing: CarThing) -> u8 {
    match car_thing {
        CarThing::RecoveryMode => 3,
        CarThing::TinyThing => 2,
        CarThing::OldFirmware(_) => 1,
        CarThing::Undecided => 0,
    }
}

fn identify(device: &UsbDevice) -> Option<CarThing> {
    match (device.vendor_id, device.product_id) {
        (0x1b8e, 0xc003) => Some(CarThing::RecoveryMode),
        (0x1d6b, 0x1014) => Some(CarThing::OldFirmware(OldFirmware::ThingLabs)),
        (0x18d1, 0x4e40) => Some(CarThing::OldFirmware(OldFirmware::AdbGadget)),
        (0x1d6b, 0x0104) => match device.product.as_deref() {
            None => Some(CarThing::Undecided),
            Some(TINYTHING_PRODUCT) => Some(CarThing::TinyThing),
            Some(_) => Some(CarThing::OldFirmware(OldFirmware::OtherLinux)),
        },
        _ => None,
    }
}
