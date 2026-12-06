# 12: TinyThing on the real Device

**What to build:** The Device daemon and the Device app run on the real Device from the TinyThing OS image. The Device app draws straight to the display, the real dial, buttons and touchscreen drive the same actions as in the Simulator, the Device daemon controls brightness, and the Tray app on Windows connects to it over the USB network and shows Now Playing on the real screen.

**Blocked by:** 01, 03, 04, 11

**Status:** in-progress

- [ ] Device daemon and Device app built for the Device and included in the image (Device app on the app partition), started and supervised by the system (2026-12-06: built into the image, recipe `tinything-device`, units `tinything-daemon` and `tinything-app` with `Restart=always`, Device app at `/opt/tinything` through `opt-overlay@tinything`; contents checked in the squashfs; not flashed yet)
- [ ] Device daemon listens only on the USB network interface
- [ ] Dial turn, dial press, buttons 1-4, back button and touch mapped to the existing actions
- [ ] Brightness control from the Device daemon works on the real backlight
- [ ] The Tray app finds and connects to the real Device with no configuration
- [ ] Unplug and replug of the Device recovers by itself (verified by hand)
- [ ] Boot time to the first drawn screen and Device memory use measured and noted (2026-12-06, started by hand: first frame about 40 ms after the Device app starts; Device app 9 MB resident idle, 15.5 MB playing a CJK title, about 2 % of one core; Device daemon 3.3 MB. Boot to first frame waits for the flashed image)

## Comments

- 2026-12-06: facts confirmed on the Device: display `card1` (meson-drm, DSI-1, 480x800 portrait, drawn with `SLINT_KMS_ROTATION=90`, unconfirmed by eye); USB network interface `uncm0`; input event0 gpio-keys-polled (KEY_1..4, ESC, ENTER, M), event1 rotary (REL_HWHEEL), event2 tlsc6x (multitouch protocol B, axes 0..479 and 0..799), all grabbed with EVIOCGRAB; backlight `/sys/class/backlight/backlight`, max_brightness 160. The Tray app reached Connected with `--device 10.42.1.58:47800`.

### Hand check (the user, at the Device)

With the programs started by hand (now) or after the Flash:

1. The picture is upright in landscape. If it is upside down: `ssh tinything 'echo SLINT_KMS_ROTATION=270 > /var/lib/tinything/device-app.env && systemctl restart tinything-app'` after the Flash (before it, restart the hand-started app with that variable).
2. A Japanese, Chinese or Korean title and an accented Latin one are readable.
3. Turning the dial clockwise raises the Volume (else flip the sign in `crates/device-app/src/evdev.rs`, the `if value > 0` line).
4. Dial press plays/pauses; buttons 1, 2, 3 are previous, play/pause, next; back toggles Now Playing and Clock; button 4 and the top button do nothing; holding a button acts once.
5. Touch: the three controls and a tap on the progress bar; a touch on a dark screen only wakes it.
6. Brightness in the Settings window changes the real backlight; screen off and on works.
7. Unplug and replug the Device: it comes back and the Tray app reconnects by itself.
