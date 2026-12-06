# 22: Faster first screen

**What to build:** The Device shows its first screen as early as boot allows. Today the Device app is ordered after the Device daemon, which waits for the USB gadget, adbd, systemd-networkd and `network.target`, although the Device app draws its first frame about 40 ms after it starts and needs no network for that (it shows its not-connected state). The Device app starts as soon as the display and the app partition are there, and connects to the Device daemon by itself once it is up; neither program waits for `network-online.target`.

**Blocked by:** 12

**Status:** open

- [ ] Boot to first frame measured before the change and recorded here: the journal's monotonic time (from the kernel's start) of the Device app's "first frame drawn" line, on the first boot and on a later boot (known now: kernel 1.7 s, userspace about 12 s to multi-user, of it 3.2 s SSH host keys on the first boot and 2.3 s local-fs mounts)
- [ ] `tinything-app.service` no longer `After=tinything-daemon.service`; it keeps only what drawing needs (app partition overlay, display)
- [ ] The Device app retries the local socket until the Device daemon answers, without a crash or a restart loop (seam 3 test with a fake socket that appears late, or checked by hand if the seam does not reach it)
- [ ] Neither unit waits for `network-online.target`; the Device daemon still starts after the USB gadget it listens on
- [ ] Boot to first frame measured after the change and recorded; the target is set from the two measurements, not before them
- [ ] The bootloader logo stays on screen until the first frame (no black gap noticed by hand); a splash of our own is not needed
- [ ] Verified on the Device: first frame shows the not-connected state, then Now Playing once the Tray app connects
