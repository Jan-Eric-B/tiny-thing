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
        assert_eq!(
            classify(&[UsbDevice::new(0x1d6b, 0x0104)]),
            Some(CarThing::Undecided)
        );
    }

    #[test]
    fn any_decided_car_thing_wins_over_an_undecided_gadget() {
        let undecided = UsbDevice::new(0x1d6b, 0x0104);
        assert_eq!(
            classify(&[undecided.clone(), thing_labs()]),
            Some(CarThing::OldFirmware(OldFirmware::ThingLabs))
        );
        assert_eq!(
            classify(&[tinything(), undecided]),
            Some(CarThing::TinyThing)
        );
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
    use tray_core::guidance::{Guidance, GuidanceWatch, SETTLE};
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

    fn recovery_mode_unplugged(usb: &FakeUsbDevices) {
        usb.unplug(0x1b8e, 0xc003);
    }

    /// The Car Thing the watch has settled on.
    fn seen(car_thing: &watch::Receiver<Option<CarThing>>) -> Option<CarThing> {
        *car_thing.borrow()
    }

    /// The guidance the settled Car Thing calls for.
    fn shown(car_thing: &watch::Receiver<Option<CarThing>>) -> Option<Guidance> {
        seen(car_thing).and_then(Guidance::for_car_thing)
    }

    #[test]
    fn the_settle_time_outlasts_a_reconnect_during_a_flash() {
        // flashthing waits 5 s after resetting the Car Thing, and Windows
        // takes its time to list it again.
        assert!(SETTLE >= Duration::from_secs(10), "{SETTLE:?}");
    }

    #[test]
    fn each_state_calls_for_its_guidance() {
        assert_eq!(
            Guidance::for_car_thing(CarThing::RecoveryMode),
            Some(Guidance::Flash)
        );
        assert_eq!(
            Guidance::for_car_thing(CarThing::OldFirmware(OldFirmware::AdbGadget)),
            Some(Guidance::EnterRecoveryMode {
                firmware: OldFirmware::AdbGadget
            })
        );
        assert_eq!(Guidance::for_car_thing(CarThing::TinyThing), None);
        assert_eq!(Guidance::for_car_thing(CarThing::Undecided), None);
    }

    #[tokio::test(start_paused = true)]
    async fn no_car_thing_is_seen_without_one() {
        let usb = FakeUsbDevices::new();
        let watch = GuidanceWatch::start(&usb);
        let car_thing = watch.car_thing();
        settle().await;
        assert_eq!(seen(&car_thing), None);
        usb.plug(keyboard());
        settle().await;
        assert_eq!(seen(&car_thing), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_car_thing_already_plugged_in_at_the_start_gets_guidance() {
        let usb = FakeUsbDevices::new();
        usb.plug(recovery_mode());
        let watch = GuidanceWatch::start(&usb);
        settle().await;
        assert_eq!(shown(&watch.car_thing()), Some(Guidance::Flash));
    }

    #[tokio::test(start_paused = true)]
    async fn old_firmware_leads_to_entering_recovery_mode() {
        let usb = FakeUsbDevices::new();
        let watch = GuidanceWatch::start(&usb);
        usb.plug(thing_labs());
        settle().await;
        assert_eq!(
            shown(&watch.car_thing()),
            Some(Guidance::EnterRecoveryMode {
                firmware: OldFirmware::ThingLabs
            })
        );
    }

    #[tokio::test(start_paused = true)]
    async fn recovery_mode_leads_to_the_flash() {
        let usb = FakeUsbDevices::new();
        let watch = GuidanceWatch::start(&usb);
        usb.plug(recovery_mode());
        settle().await;
        assert_eq!(shown(&watch.car_thing()), Some(Guidance::Flash));
    }

    #[tokio::test(start_paused = true)]
    async fn a_tinything_is_seen_and_needs_no_guidance() {
        let usb = FakeUsbDevices::new();
        let watch = GuidanceWatch::start(&usb);
        let car_thing = watch.car_thing();
        usb.plug(tinything());
        settle().await;
        assert_eq!(seen(&car_thing), Some(CarThing::TinyThing));
        assert_eq!(shown(&car_thing), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_tinything_after_a_flash_clears_the_guidance_at_once() {
        let usb = FakeUsbDevices::new();
        let watch = GuidanceWatch::start(&usb);
        let car_thing = watch.car_thing();
        usb.plug(recovery_mode());
        settle().await;
        // The Flash is done and the Car Thing starts TinyThing OS.
        usb.set(vec![tinything()]);
        settle().await;
        assert_eq!(seen(&car_thing), Some(CarThing::TinyThing));
        assert_eq!(shown(&car_thing), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_linux_gadget_without_a_product_is_seen_but_gets_no_guidance_until_it_has_one() {
        let usb = FakeUsbDevices::new();
        let watch = GuidanceWatch::start(&usb);
        let car_thing = watch.car_thing();
        usb.plug(UsbDevice::new(0x1d6b, 0x0104));
        settle().await;
        assert_eq!(seen(&car_thing), Some(CarThing::Undecided));
        assert_eq!(shown(&car_thing), None);
        usb.set(vec![other_linux()]);
        settle().await;
        assert_eq!(
            shown(&car_thing),
            Some(Guidance::EnterRecoveryMode {
                firmware: OldFirmware::OtherLinux
            })
        );
    }

    #[tokio::test(start_paused = true)]
    async fn switching_states_while_the_guidance_is_open_updates_it_at_once() {
        let usb = FakeUsbDevices::new();
        let watch = GuidanceWatch::start(&usb);
        let car_thing = watch.car_thing();
        usb.plug(thing_labs());
        settle().await;
        // The user puts the Car Thing into recovery mode: it reappears as
        // another device.
        usb.set(vec![recovery_mode()]);
        settle().await;
        assert_eq!(shown(&car_thing), Some(Guidance::Flash));
        // The settle time of the old identity must not clear it later.
        advance(SETTLE * 2).await;
        assert_eq!(shown(&car_thing), Some(Guidance::Flash));
    }

    #[tokio::test(start_paused = true)]
    async fn a_car_thing_is_forgotten_only_after_the_settle_time() {
        let usb = FakeUsbDevices::new();
        let watch = GuidanceWatch::start(&usb);
        let car_thing = watch.car_thing();
        usb.plug(recovery_mode());
        settle().await;
        recovery_mode_unplugged(&usb);
        settle().await;
        assert_eq!(seen(&car_thing), Some(CarThing::RecoveryMode));
        advance(SETTLE - Duration::from_millis(100)).await;
        assert_eq!(seen(&car_thing), Some(CarThing::RecoveryMode));
        advance(Duration::from_millis(200)).await;
        assert_eq!(seen(&car_thing), None);
    }

    #[tokio::test(start_paused = true)]
    async fn an_unplugged_tinything_is_forgotten_after_the_settle_time_too() {
        let usb = FakeUsbDevices::new();
        let watch = GuidanceWatch::start(&usb);
        let car_thing = watch.car_thing();
        usb.plug(tinything());
        settle().await;
        usb.unplug(0x1d6b, 0x0104);
        settle().await;
        advance(SETTLE - Duration::from_millis(100)).await;
        assert_eq!(seen(&car_thing), Some(CarThing::TinyThing));
        advance(Duration::from_millis(200)).await;
        assert_eq!(seen(&car_thing), None);
    }

    #[tokio::test(start_paused = true)]
    async fn reconnects_during_a_flash_keep_the_guidance() {
        let usb = FakeUsbDevices::new();
        let watch = GuidanceWatch::start(&usb);
        let mut car_thing = watch.car_thing();
        usb.plug(recovery_mode());
        settle().await;
        car_thing.borrow_and_update();
        // The Flash makes the Car Thing reconnect, over and over, each time
        // after a gap of several seconds.
        for gap in [6, 8, 7] {
            recovery_mode_unplugged(&usb);
            settle().await;
            advance(Duration::from_secs(gap)).await;
            assert_eq!(shown(&car_thing), Some(Guidance::Flash), "gap {gap} s");
            usb.plug(recovery_mode());
            settle().await;
        }
        advance(SETTLE * 2).await;
        assert_eq!(shown(&car_thing), Some(Guidance::Flash));
        assert!(!car_thing.has_changed().unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn a_second_unplug_gets_its_own_settle_time() {
        let usb = FakeUsbDevices::new();
        let watch = GuidanceWatch::start(&usb);
        let car_thing = watch.car_thing();
        usb.plug(recovery_mode());
        settle().await;
        recovery_mode_unplugged(&usb);
        settle().await;
        advance(Duration::from_secs(8)).await;
        usb.plug(recovery_mode());
        settle().await;
        recovery_mode_unplugged(&usb);
        settle().await;
        advance(SETTLE - Duration::from_secs(1)).await;
        // Well past the settle time of the first unplug, inside the second's.
        assert_eq!(shown(&car_thing), Some(Guidance::Flash));
        advance(Duration::from_millis(1_100)).await;
        assert_eq!(shown(&car_thing), None);
    }

    #[tokio::test(start_paused = true)]
    async fn the_car_thing_stays_followable_while_the_watch_lives_even_when_its_source_ends() {
        let usb = FakeUsbDevices::new();
        usb.plug(recovery_mode());
        let watch = GuidanceWatch::start(&usb);
        let mut car_thing = watch.car_thing();
        settle().await;
        // The USB devices are no longer followed, so the watching task ends.
        drop(usb);
        advance(SETTLE * 2).await;
        // Those who follow the Car Thing must not take that for the end.
        assert_eq!(*car_thing.borrow_and_update(), Some(CarThing::RecoveryMode));
        assert!(car_thing.has_changed().is_ok());
        drop(watch);
        assert!(car_thing.has_changed().is_err());
    }
}

mod announcer {
    use super::*;
    use std::time::Duration;
    use tray_core::announce::{Announcer, FakeNotifier, QUIET_PERIOD};
    use tray_core::guidance::{GuidanceKind, GuidanceWatch, SETTLE};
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
        _watch: GuidanceWatch,
    }

    fn setup() -> Setup {
        let usb = FakeUsbDevices::new();
        let notifier = FakeNotifier::new();
        let watch = GuidanceWatch::start(&usb);
        let announcer = Announcer::start(watch.car_thing(), notifier.clone());
        Setup {
            usb,
            notifier,
            announcer,
            _watch: watch,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn guidance_appearing_is_announced_once() {
        let Setup {
            usb,
            notifier,
            announcer: _announcer,
            _watch,
        } = setup();
        settle().await;
        assert!(notifier.shown().is_empty());
        usb.plug(recovery_mode());
        settle().await;
        assert_eq!(notifier.shown(), [GuidanceKind::Flash]);
        advance(Duration::from_secs(1)).await;
        assert_eq!(notifier.shown().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn guidance_there_from_the_start_is_announced() {
        let usb = FakeUsbDevices::new();
        usb.plug(thing_labs());
        let notifier = FakeNotifier::new();
        let watch = GuidanceWatch::start(&usb);
        let _announcer = Announcer::start(watch.car_thing(), notifier.clone());
        settle().await;
        assert_eq!(notifier.shown(), [GuidanceKind::EnterRecoveryMode]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_tinything_and_unrelated_devices_announce_nothing() {
        let Setup {
            usb,
            notifier,
            announcer: _announcer,
            _watch,
        } = setup();
        usb.plug(tinything());
        usb.plug(keyboard());
        usb.plug(UsbDevice::new(0x1d6b, 0x0104));
        advance(SETTLE * 2).await;
        assert!(notifier.shown().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_change_of_kind_is_announced_as_that_kind() {
        let Setup {
            usb,
            notifier,
            announcer: _announcer,
            _watch,
        } = setup();
        usb.plug(thing_labs());
        settle().await;
        usb.set(vec![recovery_mode()]);
        settle().await;
        assert_eq!(
            notifier.shown(),
            [GuidanceKind::EnterRecoveryMode, GuidanceKind::Flash]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_change_inside_a_kind_is_not_announced_again() {
        let Setup {
            usb,
            notifier,
            announcer: _announcer,
            _watch,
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
            _watch,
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
            _watch,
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
            _watch,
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
            _watch,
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
            _watch,
        } = setup();
        usb.plug(thing_labs());
        settle().await;
        assert_eq!(notifier.shown().len(), 1);
        drop(announcer);
        // Another kind would be announced at once by a live Announcer.
        usb.set(vec![recovery_mode()]);
        settle().await;
        assert_eq!(notifier.shown().len(), 1);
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

    /// The OS package's version defaults to the workspace version, and the
    /// OS reports `DISTRO_VERSION` as its `VERSION_ID`: if they differ, the
    /// Tray app sends the same OS update again and again.
    #[test]
    fn the_os_version_is_the_workspace_version() {
        let conf = read_from_repository("os/meta-tinything/conf/distro/tinything.conf");
        assert_eq!(
            quoted_value(&conf, "DISTRO_VERSION", " = "),
            env!("CARGO_PKG_VERSION"),
            "`release-tool cut` sets both"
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
