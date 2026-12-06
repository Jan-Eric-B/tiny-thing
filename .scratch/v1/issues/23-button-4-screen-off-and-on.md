# 23: Button 4 turns the screen off and on

**What to build:** Button 4 turns the Backlight off, and pressed again turns it back on. It is a fixed action decided in the Device app (ADR-0006: the Device app decides the Backlight), with no setting and no protocol change. While the screen was turned off by hand it stays off like the Screen off setting leaves it, but with its own wake rule (below), so the Device stays dark at night.

**Blocked by:** 12

**Status:** open

- [ ] Spec (Device screens and input) says "button 4 = screen off/on" (done with this ticket)
- [ ] Button 4 with the screen on turns the Backlight off; button 4 while the screen is off (by hand or by Screen off) or dimmed turns it on at Brightness
- [ ] Wake rule while off by hand (decided by the user 2026-12-06): any input wakes it (button 4, buttons 1-3, back, the dial, a touch), and the first input only wakes, as today for Screen off, so nothing is skipped in the dark by accident; a song change, a new Connected or the Dim when idle and Screen off timers do not turn it on
- [ ] The Device daemon's safety floor still lights the screen when the link to the Device app ends (ADR-0006), so a crash never leaves a dark Device
- [ ] Seam 3 tests with a fake clock: off by button 4 and on again; stays off across a song change and a new Connected; a touch, a button or the dial wakes it and does nothing else; Screen off and Dim when idle behave as before when button 4 was not used
- [ ] Verified by hand on the Device

**Decided (2026-12-06):** any input wakes the screen and only wakes it. Whether a button may act in the dark instead is not a setting now; it belongs to the button mapping (ticket 25) as a per-button choice. Still to decide while building: whether "off by hand" needs its own term in GLOSSARY.md, next to Screen off (the setting).
