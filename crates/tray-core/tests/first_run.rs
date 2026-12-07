//! Seam: first-run guidance. The Tray core tells which state a plugged-in Car
//! Thing is in from the USB identities the operating system lists, offers the
//! matching guidance while it is, and announces it once.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use tray_core::usb::{CarThing, OldFirmware, UsbDevice, classify};

fn thing_labs() -> UsbDevice {
    UsbDevice::new(0x1d6b, 0x1014)
}

fn adb_gadget() -> UsbDevice {
    UsbDevice::new(0x18d1, 0x4e40)
}

fn recovery_mode() -> UsbDevice {
    UsbDevice::new(0x1b8e, 0xc003)
}

fn tinything() -> UsbDevice {
    UsbDevice::new(0x1d6b, 0x0104).with_product("TinyThing")
}

fn other_linux() -> UsbDevice {
    UsbDevice::new(0x1d6b, 0x0104).with_product("DeskThing")
}

fn keyboard() -> UsbDevice {
    UsbDevice::new(0x046d, 0xc31c).with_product("USB Keyboard")
}

mod classification {
    use super::*;

    #[test]
    fn recovery_mode_is_told_by_its_amlogic_identity() {
        assert_eq!(classify(&[recovery_mode()]), Some(CarThing::RecoveryMode));
    }

    #[test]
    fn thing_labs_firmware_is_old_firmware() {
        assert_eq!(
            classify(&[thing_labs()]),
            Some(CarThing::OldFirmware(OldFirmware::ThingLabs))
        );
    }

    #[test]
    fn the_adb_gadget_is_old_firmware() {
        assert_eq!(
            classify(&[adb_gadget()]),
            Some(CarThing::OldFirmware(OldFirmware::AdbGadget))
        );
    }

    #[test]
    fn a_linux_gadget_named_tinything_is_a_tinything() {
        assert_eq!(classify(&[tinything()]), Some(CarThing::TinyThing));
    }

    #[test]
    fn a_linux_gadget_with_another_name_is_other_old_firmware() {
        assert_eq!(
            classify(&[other_linux()]),
            Some(CarThing::OldFirmware(OldFirmware::OtherLinux))
        );
    }

    #[test]
    fn a_linux_gadget_without_a_product_string_is_not_decided_yet() {
        assert_eq!(classify(&[UsbDevice::new(0x1d6b, 0x0104)]), None);
    }

    #[test]
    fn an_unrelated_device_is_no_car_thing() {
        assert_eq!(classify(&[keyboard()]), None);
        assert_eq!(classify(&[]), None);
    }

    #[test]
    fn a_car_thing_is_found_among_other_devices() {
        assert_eq!(
            classify(&[keyboard(), recovery_mode(), keyboard()]),
            Some(CarThing::RecoveryMode)
        );
    }

    #[test]
    fn recovery_mode_wins_over_a_tinything_and_old_firmware() {
        let all = [thing_labs(), tinything(), recovery_mode()];
        assert_eq!(classify(&all), Some(CarThing::RecoveryMode));
        let reversed = [recovery_mode(), tinything(), thing_labs()];
        assert_eq!(classify(&reversed), Some(CarThing::RecoveryMode));
    }

    #[test]
    fn a_tinything_wins_over_old_firmware() {
        assert_eq!(
            classify(&[thing_labs(), tinything()]),
            Some(CarThing::TinyThing)
        );
        assert_eq!(
            classify(&[tinything(), other_linux()]),
            Some(CarThing::TinyThing)
        );
    }
}

mod guidance {
    use super::*;
    use std::time::Duration;
    use tokio::sync::watch;
    use tray_core::guidance::{
        BACKUP_NOTE, FLASHTHING_VERSION, FLASHTHING_WINDOWS_SHA256, Guidance, GuidanceWatch,
        IMAGE_FILE, SETTLE,
    };
    use tray_core::usb::FakeUsbDevices;

    /// Lets the watching task see what changed, the clock still.
    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    async fn advance(by: Duration) {
        tokio::time::advance(by).await;
        settle().await;
    }

    fn flash() -> Guidance {
        Guidance::Flash {
            flashthing_version: FLASHTHING_VERSION,
            flashthing_sha256: FLASHTHING_WINDOWS_SHA256,
            image_file: IMAGE_FILE,
            backup_note: BACKUP_NOTE,
        }
    }

    fn enter_recovery_mode(firmware: OldFirmware) -> Guidance {
        Guidance::EnterRecoveryMode { firmware }
    }

    fn shown(guidance: &watch::Receiver<Option<Guidance>>) -> Option<Guidance> {
        guidance.borrow().clone()
    }

    #[test]
    fn the_flash_data_is_the_pinned_flashthing() {
        assert_eq!(FLASHTHING_VERSION, "0.6.0");
        assert_eq!(
            FLASHTHING_WINDOWS_SHA256,
            "9791ab9d1493dbc1e9376dc286a17cee929a6cd99dea0ed1515b16bc6c8f8e32"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn no_car_thing_gives_no_guidance() {
        let usb = FakeUsbDevices::new();
        let guidance = GuidanceWatch::start(&usb);
        settle().await;
        assert_eq!(shown(&guidance), None);
        usb.plug(keyboard());
        settle().await;
        assert_eq!(shown(&guidance), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_car_thing_already_plugged_in_at_the_start_gets_guidance() {
        let usb = FakeUsbDevices::new();
        usb.plug(recovery_mode());
        let guidance = GuidanceWatch::start(&usb);
        settle().await;
        assert_eq!(shown(&guidance), Some(flash()));
    }

    #[tokio::test(start_paused = true)]
    async fn old_firmware_leads_to_entering_recovery_mode() {
        let usb = FakeUsbDevices::new();
        let guidance = GuidanceWatch::start(&usb);
        usb.plug(thing_labs());
        settle().await;
        assert_eq!(
            shown(&guidance),
            Some(enter_recovery_mode(OldFirmware::ThingLabs))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn recovery_mode_leads_to_the_flash() {
        let usb = FakeUsbDevices::new();
        let guidance = GuidanceWatch::start(&usb);
        usb.plug(recovery_mode());
        settle().await;
        assert_eq!(shown(&guidance), Some(flash()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_tinything_needs_no_guidance() {
        let usb = FakeUsbDevices::new();
        let guidance = GuidanceWatch::start(&usb);
        usb.plug(tinything());
        advance(SETTLE * 2).await;
        assert_eq!(shown(&guidance), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_linux_gadget_without_a_product_gives_no_guidance_until_it_has_one() {
        let usb = FakeUsbDevices::new();
        let guidance = GuidanceWatch::start(&usb);
        usb.plug(UsbDevice::new(0x1d6b, 0x0104));
        settle().await;
        assert_eq!(shown(&guidance), None);
        usb.set(vec![other_linux()]);
        settle().await;
        assert_eq!(
            shown(&guidance),
            Some(enter_recovery_mode(OldFirmware::OtherLinux))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn switching_states_while_the_guidance_is_open_updates_it_at_once() {
        let usb = FakeUsbDevices::new();
        let guidance = GuidanceWatch::start(&usb);
        usb.plug(thing_labs());
        settle().await;
        // The user puts the Car Thing into recovery mode: it reappears as
        // another device.
        usb.set(vec![recovery_mode()]);
        settle().await;
        assert_eq!(shown(&guidance), Some(flash()));
        // The settle time of the old identity must not clear it later.
        advance(SETTLE * 2).await;
        assert_eq!(shown(&guidance), Some(flash()));
    }

    #[tokio::test(start_paused = true)]
    async fn guidance_clears_only_after_the_settle_time() {
        let usb = FakeUsbDevices::new();
        let guidance = GuidanceWatch::start(&usb);
        usb.plug(recovery_mode());
        settle().await;
        usb.unplug(0x1b8e, 0xc003);
        settle().await;
        assert_eq!(shown(&guidance), Some(flash()));
        advance(SETTLE - Duration::from_millis(100)).await;
        assert_eq!(shown(&guidance), Some(flash()));
        advance(Duration::from_millis(200)).await;
        assert_eq!(shown(&guidance), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_reconnect_inside_the_settle_time_keeps_the_guidance() {
        let usb = FakeUsbDevices::new();
        let mut guidance = GuidanceWatch::start(&usb);
        usb.plug(recovery_mode());
        settle().await;
        guidance.borrow_and_update();
        // The Flash makes the device reconnect, over and over.
        for _ in 0..3 {
            usb.unplug(0x1b8e, 0xc003);
            settle().await;
            advance(Duration::from_secs(2)).await;
            assert_eq!(shown(&guidance), Some(flash()));
            usb.plug(recovery_mode());
            settle().await;
        }
        advance(SETTLE * 2).await;
        assert_eq!(shown(&guidance), Some(flash()));
        assert!(!guidance.has_changed().unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn a_second_unplug_gets_its_own_settle_time() {
        let usb = FakeUsbDevices::new();
        let guidance = GuidanceWatch::start(&usb);
        usb.plug(recovery_mode());
        settle().await;
        usb.unplug(0x1b8e, 0xc003);
        settle().await;
        advance(Duration::from_secs(2)).await;
        usb.plug(recovery_mode());
        settle().await;
        usb.unplug(0x1b8e, 0xc003);
        settle().await;
        advance(Duration::from_secs(2)).await;
        // Four seconds after the first unplug, two after the second.
        assert_eq!(shown(&guidance), Some(flash()));
        advance(Duration::from_millis(1_100)).await;
        assert_eq!(shown(&guidance), None);
    }
}

mod announcer {
    use super::*;
    use std::time::Duration;
    use tray_core::announce::{Announcer, FakeNotifier, QUIET_PERIOD};
    use tray_core::guidance::{GuidanceWatch, SETTLE};
    use tray_core::usb::FakeUsbDevices;

    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    async fn advance(by: Duration) {
        tokio::time::advance(by).await;
        settle().await;
    }

    struct Setup {
        usb: FakeUsbDevices,
        notifier: FakeNotifier,
        announcer: Announcer,
    }

    fn setup() -> Setup {
        let usb = FakeUsbDevices::new();
        let notifier = FakeNotifier::new();
        let announcer = Announcer::start(GuidanceWatch::start(&usb), notifier.clone());
        Setup {
            usb,
            notifier,
            announcer,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn guidance_appearing_is_announced_once() {
        let Setup {
            usb,
            notifier,
            announcer: _announcer,
        } = setup();
        settle().await;
        assert!(notifier.shown().is_empty());
        usb.plug(recovery_mode());
        settle().await;
        assert_eq!(notifier.shown().len(), 1);
        advance(Duration::from_secs(1)).await;
        assert_eq!(notifier.shown().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn guidance_there_from_the_start_is_announced() {
        let usb = FakeUsbDevices::new();
        usb.plug(thing_labs());
        let notifier = FakeNotifier::new();
        let _announcer = Announcer::start(GuidanceWatch::start(&usb), notifier.clone());
        settle().await;
        assert_eq!(notifier.shown().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_tinything_and_unrelated_devices_announce_nothing() {
        let Setup {
            usb,
            notifier,
            announcer: _announcer,
        } = setup();
        usb.plug(tinything());
        usb.plug(keyboard());
        advance(SETTLE * 2).await;
        assert!(notifier.shown().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_change_of_kind_is_announced_with_other_words() {
        let Setup {
            usb,
            notifier,
            announcer: _announcer,
        } = setup();
        usb.plug(thing_labs());
        settle().await;
        usb.set(vec![recovery_mode()]);
        settle().await;
        let shown = notifier.shown();
        assert_eq!(shown.len(), 2);
        assert_ne!(shown[0].title, shown[1].title);
        assert_ne!(shown[0].body, shown[1].body);
    }

    #[tokio::test(start_paused = true)]
    async fn a_change_inside_a_kind_is_not_announced_again() {
        let Setup {
            usb,
            notifier,
            announcer: _announcer,
        } = setup();
        usb.plug(thing_labs());
        settle().await;
        usb.set(vec![other_linux()]);
        settle().await;
        assert_eq!(notifier.shown().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn guidance_clearing_announces_nothing() {
        let Setup {
            usb,
            notifier,
            announcer: _announcer,
        } = setup();
        usb.plug(recovery_mode());
        settle().await;
        usb.unplug(0x1b8e, 0xc003);
        settle().await;
        advance(SETTLE * 2).await;
        assert_eq!(notifier.shown().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn the_same_kind_again_inside_the_quiet_period_is_not_announced() {
        let Setup {
            usb,
            notifier,
            announcer: _announcer,
        } = setup();
        usb.plug(recovery_mode());
        settle().await;
        usb.unplug(0x1b8e, 0xc003);
        settle().await;
        advance(SETTLE * 2).await;
        usb.plug(recovery_mode());
        advance(Duration::from_secs(1)).await;
        assert_eq!(notifier.shown().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn the_same_kind_again_after_the_quiet_period_is_announced() {
        let Setup {
            usb,
            notifier,
            announcer: _announcer,
        } = setup();
        usb.plug(recovery_mode());
        settle().await;
        usb.unplug(0x1b8e, 0xc003);
        settle().await;
        advance(QUIET_PERIOD + SETTLE).await;
        usb.plug(recovery_mode());
        settle().await;
        assert_eq!(notifier.shown().len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn going_back_to_a_kind_inside_its_quiet_period_is_not_announced() {
        let Setup {
            usb,
            notifier,
            announcer: _announcer,
        } = setup();
        usb.plug(thing_labs());
        settle().await;
        usb.set(vec![recovery_mode()]);
        settle().await;
        usb.set(vec![thing_labs()]);
        settle().await;
        assert_eq!(notifier.shown().len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_dropped_announcer_announces_nothing_more() {
        let Setup {
            usb,
            notifier,
            announcer,
        } = setup();
        drop(announcer);
        usb.plug(recovery_mode());
        settle().await;
        assert!(notifier.shown().is_empty());
    }
}

/// The constants the guidance states must not drift from the files that
/// decide them.
mod drift {
    use std::path::Path;
    use tray_core::guidance::FLASHTHING_VERSION;
    use tray_core::usb::TINYTHING_PRODUCT;

    fn read_from_repository(relative: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(relative);
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    /// The quoted value of the line `key<separator>"value"`.
    fn quoted_value(text: &str, key: &str, separator: &str) -> String {
        let prefix = format!("{key}{separator}\"");
        let line = text
            .lines()
            .find_map(|line| line.trim().strip_prefix(&prefix))
            .unwrap_or_else(|| panic!("no line {key}{separator}\"...\""));
        line.strip_suffix('"')
            .unwrap_or_else(|| panic!("{key} is not quoted"))
            .to_owned()
    }

    #[test]
    fn the_product_string_is_the_one_the_distro_gives_the_usb_gadget() {
        let conf = read_from_repository("os/meta-tinything/conf/distro/tinything.conf");
        assert_eq!(
            quoted_value(&conf, "SUPERBIRD_USB_GADGET_PRODUCT", " = "),
            TINYTHING_PRODUCT
        );
    }

    #[test]
    fn the_flashthing_version_is_the_one_the_build_vm_pins() {
        let script = read_from_repository("os/scripts/host-setup.sh");
        assert_eq!(
            quoted_value(&script, "FLASHTHING_VERSION", "="),
            format!("v{FLASHTHING_VERSION}")
        );
    }
}
