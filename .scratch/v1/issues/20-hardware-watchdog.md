# 20: Hardware watchdog

**What to build:** A Device that hangs recovers by itself. systemd feeds the kernel's hardware watchdog (`RuntimeWatchdogSec` in the image), so a whole-system hang resets the Device. Both TinyThing units get `WatchdogSec`, and the Device daemon and the Device app send `WATCHDOG=1` heartbeats through sd_notify from their main loops, so a program that hangs (rather than crashes) is killed and started again by `Restart=always`.

**Blocked by:** 12

**Status:** open

- [ ] `RuntimeWatchdogSec` set in the image's systemd configuration (value chosen and noted); `watchdogd` no longer feeds the same watchdog device (only one owner)
- [ ] `tinything-daemon.service` and `tinything-app.service` (`os/meta-tinything/recipes-tinything/tinything-device/files/`) use `Type=notify` or `NotifyAccess=main` with `WatchdogSec`, and send `READY=1` once ready
- [ ] The heartbeat comes from the loop that does the work (the Device daemon's event loop, the Device app's Slint event loop), not from a separate thread that would keep beating while the work hangs
- [ ] Seam 2 test (fake notifier): the Device daemon sends a heartbeat at least once per half `WatchdogSec` while its loop runs, and none once the loop is stuck; outside systemd (Simulator, tests) the notifier does nothing
- [ ] Ticket 13: a new Device app that hangs on start is restarted by the watchdog and counts as a failed start, so it rolls back like one that crashes (noted in 13)
- [ ] Ticket 14: Confirm needs a healthy run; a watchdog restart within the 30 seconds counts as unhealthy (noted in 14)
- [ ] Verified by hand on the Device: `kill -STOP` on the Device app and on the Device daemon, each restarted within `WatchdogSec`, and the screen lit again (ADR-0006 safety floor); a whole-system hang (for example `echo c > /proc/sysrq-trigger`) resets the Device and it boots back to Now Playing
