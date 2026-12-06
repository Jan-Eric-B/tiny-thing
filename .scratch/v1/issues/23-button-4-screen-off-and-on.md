# 23: Button 4 turns the screen off and on

**What to build:** Button 4 turns the Backlight off, and pressed again turns it back on. It is a fixed action decided in the Device app (ADR-0006: the Device app decides the Backlight), with no setting and no protocol change. While the screen was turned off by hand it stays off like the Screen off setting leaves it, but with its own wake rule (below), so the Device stays dark at night.

**Blocked by:** 12

**Status:** open

- [ ] Spec (Device screens and input) says "button 4 = screen off/on" (done with this ticket)
- [ ] Button 4 with the screen on turns the Backlight off; button 4 while the screen is off (by hand or by Screen off) or dimmed turns it on at Brightness
- [ ] Recommended wake rule while off by hand: only button 4 or a touch wakes it (the touch only wakes, as today); a song change, a new Connected or the Dim when idle and Screen off timers do not turn it on
- [ ] The Device daemon's safety floor still lights the screen when the link to the Device app ends (ADR-0006), so a crash never leaves a dark Device
- [ ] Seam 3 tests with a fake clock: off by button 4 and on again; stays off across a song change and a new Connected; a touch wakes it and does nothing else; Screen off and Dim when idle behave as before when button 4 was not used
- [ ] Verified by hand on the Device

**Open question:** while the screen is off by hand, should the dial and buttons 1-3 wake it (as for Screen off), or act without waking it (skip a song in the dark), or be ignored? Recommendation: the dial and buttons 1-3 act without waking it, so the dark Device still works as a remote; only button 4 or a touch wakes it. Also decide whether "off by hand" needs its own term in GLOSSARY.md, next to Screen off (the setting).
