# 28: The Clock shows at once when no player is open

**What to build:** When no media session exists at all on the computer (no Spotify, Tidal or browser playing anything), the Device shows the Clock at once instead of an empty, black Now Playing screen. The 2-minute rule stays for a player that is open but paused, so a short pause does not jump away from the song.

**Blocked by:** none

**Status:** in-progress

- [ ] Find out whether the Tray core can tell "no media session" from "a session that is paused or stopped" today (the `MediaSource` adapter on Windows: no current session vs a session with no playback); if the protocol cannot carry the difference, propose the smallest change (ADR-0009 freezes the update channel only)
- [ ] Clock rule: no session -> Clock at once; paused or stopped session -> Clock after 2 minutes as now; a session appearing brings Now Playing back as now
- [ ] The back button still switches between the two screens either way
- [ ] Spec user stories 17 and 22 and GLOSSARY Clock updated
- [ ] Seam tests with a fake clock; verified by hand

## Comments

- 2026-12-07, user: the screen is black when no streaming app is open; asked whether to keep the last song or show the Clock at once. Orchestrator's recommendation: Clock at once (the last song with a dead play button misleads).
- 2026-12-07, user: build it (Clock at once when no player is open). Ticket 29: user chose a kernel patch in meta-tinything (option 1), shipped by an OS update.
