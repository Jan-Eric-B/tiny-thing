# 13: App update with rollback

**What to build:** When the Handshake shows that the Device app differs from the one bundled in the Tray app, the Tray app sends a signed Device app package; the Device daemon checks the signature, installs it beside the current one, starts it, and rolls back to the previous Device app if the new one crashes on start. The Device stays reachable throughout (ADR-0004).

**Blocked by:** 12

**Status:** open

- [ ] Device app package format with a signature over its content
- [ ] Seam 2 tests (fake file system and fake process supervision): valid package installed and started; package with a bad signature or truncated content refused and the current Device app kept; new Device app crashing on start leads to rollback and a report to the Tray app
- [ ] Seam 1 test: a version mismatch in the Handshake triggers exactly one App update
- [ ] Progress of the App update visible in the tray icon tooltip
- [ ] Verified on the real Device, including a deliberately crashing build

## Comments

- 2026-12-06 (from the ticket 12 review): the Device app binary is about 33 MB, 20 MB of it the embedded fonts (Inter and Noto Sans CJK), which never change between releases. Every App update would resend them, and with rollback the app partition (bandaid, 192 MB) holds at least two copies plus the staged update. Decide before building the package format: keep the fonts embedded, or move them into the read-only TinyThing OS image and memory-map them at run time (App updates about 13 MB, fonts then follow OS updates).
- 2026-12-06, decided by the user: the fonts move into the read-only TinyThing OS image, and the Device app memory-maps them at run time; the Simulator loads them from the repo. App updates then carry only the program (about 13 MB), and fonts change only with an OS update.
