# 21: Device logs in RAM only

**What to build:** The image keeps the system journal in RAM, as the spec (Logging) and the glossary (Device log) say. Today journald is persistent on the eMMC data partition (`SystemMaxUse=128M`), which writes the flash and keeps logs across reboots. The image sets journald to `Storage=volatile` with `RuntimeMaxUse` of about 8M; Crash reports stay in `/var/lib/tinything/crashes`, the only Device logging that survives a reboot.

**Blocked by:** 12

**Status:** in-progress

- [x] journald drop-in in the image: `Storage=volatile`, `RuntimeMaxUse=4M` (value noted below; the ticket asked about 8M), and any existing `/var/log/journal` removed or ignored on the data partition
- [ ] Crash reports still written to `/var/lib/tinything/crashes` and kept across a reboot (at most five)
- [x] Save diagnostics still carries the Device log (it comes from the Device daemon's RAM ring, not from journald) and the Crash reports (seam 1 test unchanged and passing)
- [ ] Verified on the Device: after a reboot nothing is under `/var/log/journal`; `journalctl --disk-usage` stays at or below the cap after a long run; a Crash report from before the reboot is still there

## Comments

**2026-12-06, implementation (Lane B).**

- New recipe `os/meta-tinything/recipes-core/tinything-system-config/`, in the dev image's `IMAGE_INSTALL`. `/usr/lib/systemd/journald.conf.d/50-tinything.conf`: `Storage=volatile`, `RuntimeMaxUse=4M`. 4M rather than 8M after review: the Device daemon's and the Device app's lines live twice, in the journal (their output) and in the Device daemon's 8 MiB RAM ring, and the ring is the log of record (Diagnostics carries it); the journal only needs systemd's own lines and a short tail. It sorts after systemd's `00-systemd-conf.conf` (`RuntimeMaxUse=64M`) and meta-superbird's `10-superbird.conf` (`SystemMaxUse=128M`, now unused), so its values win.
- The old journal: journald with `Storage=volatile` leaves existing files in place (journald.conf(5)), and on the Device `/var` is the data partition, which a new image does not touch, so `/usr/lib/tmpfiles.d/00-tinything-journal.conf` (`R! /var/log/journal`) removes it at every boot, from `systemd-tmpfiles-setup` (`--create --remove --boot`, after `local-fs.target`). The image's root holds no journal (checked in the squashfs: `/var/log` is a link to `volatile/log`, and no package ships `/var/log/journal`), so the image needs no step of its own for it. Today's Device keeps 8.7 MB in `/var/log/journal`.
- Crash reports: unchanged (`/var/lib/tinything/crashes` on the data partition, outside `/var/log/journal`); the box stays open for the check across a reboot on the Device. Save diagnostics: no code changed, the Device log comes from the Device daemon's RAM ring; `cargo test --workspace` passes, the logs tests included.
- Waits for the Flash: the last box (nothing under `/var/log/journal` after a reboot, `journalctl --disk-usage` at most 4M, a Crash report kept).
- 2026-12-07, read over ssh on the ticket 14 image: this boot's journal is in `/run/log/journal` (RAM), and nothing new is written under `/var/log/journal`. But `/var` is its own partition (`mmcblk0p7`, ext4, `x-systemd.makefs`) that a Flash does not touch, so `/var/log/journal` still holds four 8 MiB journal files from 2026-12-06 (an image from before this ticket), and `journalctl --disk-usage` counts them (28.2M). Proposed: a tmpfiles rule in the image that removes `/var/log/journal` at boot (`R /var/log/journal`), so a Device upgraded from an older image does not keep old logs on the flash for good. `/var/lib/tinything/crashes` does not exist yet: no Crash report has been written on this image (the ticket 13 crash package never started far enough to write one).
- 2026-12-07 (ticket 29 agent and orchestrator, read-only): the rule `R! /var/log/journal` (`/usr/lib/tmpfiles.d/00-tinything-journal.conf`) is on the Device, `systemd-tmpfiles-setup` runs with `--create --remove --boot`, `/var` was mounted before it (7.49 s vs 8.07 s), and the same rule removes scratch paths when run by hand; yet after the boots at 15:00 and 15:07 the 2026-12-06 journal files are still there. The unit logs only "Duplicate line" notices for other paths. Other rules for the same path: `h /var/log/journal +C` (journal-nocow.conf), `z` and `a+` (systemd.conf). Unexplained; check again after the next OS update's boot, then look at how tmpfiles combines an `R!` with `z`/`h`/`a+` lines on one path (an alternative: a oneshot unit with `RequiresMountsFor=/var/log` that removes the folder, ordered before journald's flush).
