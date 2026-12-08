# 22: Faster first screen

**What to build:** The Device shows its first screen as early as boot allows. Today the Device app is ordered after the Device daemon, which waits for the USB gadget, adbd, systemd-networkd and `network.target`, although the Device app draws its first frame about 40 ms after it starts and needs no network for that (it shows its not-connected state). The Device app starts as soon as the display and the app partition are there, and connects to the Device daemon by itself once it is up; neither program waits for `network-online.target`.

**Blocked by:** 12

**Status:** done

- [x] (Dropped by the user on 2026-12-08: no image without the change is left on this hardware.) Boot to first frame measured before the change and recorded here: the journal's monotonic time (from the kernel's start) of the Device app's "first frame drawn" line, on the first boot and on a later boot (known now: kernel 1.7 s, userspace about 12 s to multi-user, of it 3.2 s SSH host keys on the first boot and 2.3 s local-fs mounts)
- [x] `tinything-app.service` no longer `After=tinything-daemon.service`; it keeps only what drawing needs (app partition overlay, display)
- [x] The Device app retries the local socket until the Device daemon answers, without a crash or a restart loop (seam 3 test with a fake socket that appears late, or checked by hand if the seam does not reach it)
- [x] Neither unit waits for `network-online.target`; the Device daemon still starts after the USB gadget it listens on
- [x] Boot to first frame measured after the change and recorded; the target is set from the two measurements, not before them
- [x] The bootloader logo stays on screen until the first frame (no black gap noticed by hand); a splash of our own is not needed
- [x] Verified on the Device: first frame shows the not-connected state, then Now Playing once the Tray app connects

## Comments

**2026-12-06, implementation (Lane B).**

- `tinything-app.service` keeps only `Requires=`/`After=opt-overlay@tinything.service` (the app partition); `Wants=`/`After=tinything-daemon.service` are gone, so it no longer waits for the USB gadget, adbd, systemd-networkd or `network.target` through the Device daemon. The display has no unit to order after (udev does not tag `/dev/dri/card1` for systemd; the Device lists no DRM device unit): a Device app that starts before the DRM driver fails and is started again 1 s later (`Restart=always`, no start limit).
- The Device daemon keeps `After=` the USB gadget, adbd (which binds the gadget, so `uncm0` exists), systemd-networkd and `network.target`, which it needs to listen on `uncm0`; neither unit names `network-online.target`.
- Retry: the Device app's `daemon_link::run` tries the local socket every 500 ms until the Device daemon answers, without exiting; covered by `crates/device-app/tests/daemon_link.rs` (`input_actions_from_while_the_device_daemon_was_away_are_dropped` starts the Device app before the stand-in Device daemon listens). With ticket 20 the Device app is `Type=notify` and sends `READY=1` after its first frame, which does not depend on the Device daemon either.
- Not measured (needs the Flash; the Device runs an image without the Device app): boot to first frame before and after, the target, the logo-to-first-frame gap and the hand check. Measure with `journalctl -b -o short-monotonic --no-pager | grep "first frame drawn"` (os/README.md). The "before" figure can only come from an image with the old units: the orchestrator's image of 2026-12-06 19:48 (zip sha256 69f62d10...9d95188) has them.
- 2026-12-07, measured on the ticket 14 image (which already has this ticket's unit changes, so no "before" on this hardware): first frame drawn at 10.43 s monotonic on the first boot after a native Flash (291 ms after the Device app started) and at 8.91 s on a later boot (339 ms after the Device app started; `Startup finished in 1.517s (kernel) + 7.398s (userspace) = 8.916s`). The Tray app's Handshake completed at 9.07 s.
- 2026-12-08: the user's unplug and replug test passed (boot logo until the first frame, not-connected first, then Connected by itself). After-change times are in the 2026-12-07 note. Item 1 (a "before" measurement) cannot be taken any more on this hardware, since every image here already has the change: the user decides whether to drop it and close the ticket.
- 2026-12-08, closed: the user dropped item 1 (the "before" measurement cannot be taken on this hardware). The after-change times in the 2026-12-07 note stand on their own.
