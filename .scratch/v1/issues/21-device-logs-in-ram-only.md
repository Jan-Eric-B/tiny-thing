# 21: Device logs in RAM only

**What to build:** The image keeps the system journal in RAM, as the spec (Logging) and the glossary (Device log) say. Today journald is persistent on the eMMC data partition (`SystemMaxUse=128M`), which writes the flash and keeps logs across reboots. The image sets journald to `Storage=volatile` with `RuntimeMaxUse` of about 8M; Crash reports stay in `/var/lib/tinything/crashes`, the only Device logging that survives a reboot.

**Blocked by:** 12

**Status:** open

- [ ] journald drop-in in the image: `Storage=volatile`, `RuntimeMaxUse=8M` (value noted), and any existing `/var/log/journal` removed or ignored on the data partition
- [ ] Crash reports still written to `/var/lib/tinything/crashes` and kept across a reboot (at most five)
- [ ] Save diagnostics still carries the Device log (it comes from the Device daemon's RAM ring, not from journald) and the Crash reports (seam 1 test unchanged and passing)
- [ ] Verified on the Device: after a reboot nothing is under `/var/log/journal`; `journalctl --disk-usage` stays at or below the cap after a long run; a Crash report from before the reboot is still there
