# 12: TinyThing on the real Device

**What to build:** The Device daemon and the Device app run on the real Device from the TinyThing OS image. The Device app draws straight to the display, the real dial, buttons and touchscreen drive the same actions as in the Simulator, the Device daemon controls brightness, and the Tray app on Windows connects to it over the USB network and shows Now Playing on the real screen.

**Blocked by:** 01, 03, 04, 11

**Status:** done

- [x] Device daemon and Device app built for the Device and included in the image (Device app on the app partition), started and supervised by the system (2026-12-06: built into the image, recipe `tinything-device`, units `tinything-daemon` and `tinything-app` with `Restart=always`, Device app at `/opt/tinything` through `opt-overlay@tinything`; contents checked in the squashfs; not flashed yet)
- [x] Device daemon listens only on the USB network interface
- [x] Dial turn, dial press, buttons 1-4, back button and touch mapped to the existing actions
- [x] Brightness control from the Device daemon works on the real backlight
- [x] The Tray app finds and connects to the real Device with no configuration
- [x] Unplug and replug of the Device recovers by itself (verified by hand)
- [x] Boot time to the first drawn screen and Device memory use measured and noted (2026-12-06, started by hand: first frame about 40 ms after the Device app starts; Device app 9 MB resident idle, 15.5 MB playing a CJK title, about 2 % of one core; Device daemon 3.3 MB. Boot to first frame waits for the flashed image)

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
- 2026-12-06, hand check by the user (hand-started build): picture upright with SLINT_KMS_ROTATION=90; Japanese, Chinese and Korean titles look good; dial turn raises the Volume (sign right), dial press and buttons work; touch works; brightness changes the real backlight. Replug: the Car Thing reboots (USB power), so the hand-started programs were gone and the Tray app could not connect; restarting them by hand brought it back. The real replug check needs the flashed image with the services. The user saw a short flash of other content on the ThingLabs splash during boot (probably the console or the getty on tty1, masked in the new image): look for it after the Flash. A Tray app built from main (protocol 11) cannot connect to the hand-started protocol 10 programs; use ../tt-handcheck.
- 2026-12-07, read over ssh on the ticket 14 image (natively Flashed): the Device daemon's Tray port 47800 is bound to `0.0.0.0` with `SO_BINDTODEVICE uncm0` (`--tray-interface uncm0`), so it answers on the USB network only; the local socket is `127.0.0.1:47801`. Also listening: sshd on port 22 (all addresses), systemd-resolved's LLMNR on 5355 (all addresses) and DNS on 127.0.0.53/54, and something on `127.0.0.1:8891` (not yet identified). LLMNR and the unknown local port are for ticket 15 (release hardening). First frame 10.43 s after the kernel's start on the first boot after the Flash, 8.91 s on a later boot (`Startup finished in 1.517s (kernel) + 7.398s (userspace)`); the Tray app's Handshake completed 0.15 s after that frame. Device app 10.8 MB resident (3.0 MB anonymous) on the Clock after an App update.
- 2026-12-08: closed. Services built into the image and supervised (tickets 13, 14, 20), Tray port only on uncm0 (SO_BINDTODEVICE, read 2026-12-07), the Tray app finds the Device with no configuration, the user's unplug and replug test passed (2026-12-07), boot time and memory noted above.
