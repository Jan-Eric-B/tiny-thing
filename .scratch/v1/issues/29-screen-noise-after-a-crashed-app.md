# 29: Screen noise left after a crashed Device app

**What to build:** After a Device app that crashed at its start is rolled back (ticket 13 hand check step 3), the good Device app drew the Clock, but a band of noise covered about the right third of the screen. It went away later. Find out why the good app did not paint over it, and make every Device app start paint the whole screen at least once.

**Blocked by:** none

**Status:** open

- [ ] Reproduce on the Device: install `device-app-crash-0.1.0.ttapp` (`target\p8\dist`), wait for the rollback, look at the screen (a phone photo is enough); note whether the noise shows while the crash app runs, after the rollback, or both
- [ ] Suspect: the Slint `linuxkms` software renderer repaints only changed regions, and a fresh scan-out buffer (or the one the crashed app left) holds old memory; check the Slint version's repaint buffer type and whether the first frame is a full repaint (Context7 for the Slint version in Cargo.lock)
- [ ] Fix so the first frame after every start covers the whole screen; seam test if the renderer can be observed, else a hand check
- [ ] Verified by hand: crash package, rollback, no noise

## Comments

- 2026-12-07, user photo: Clock 15:25 drawn correctly on the left, a vertical band of cyan and white noise over the right third (where the Artwork box sits on Now Playing). It disappeared later; the user did not say whether by itself or after the back button.
