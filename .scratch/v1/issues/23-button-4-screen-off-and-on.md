# 23: Button 4 turns the screen off and on

**What to build:** Button 4 turns the Backlight off, and pressed again turns it back on. It is a fixed action decided in the Device app (ADR-0006: the Device app decides the Backlight), with no setting and no protocol change. While the screen was turned off by hand it stays off like the Screen off setting leaves it, but with its own wake rule (below), so the Device stays dark at night.

**Blocked by:** 12

**Status:** done

- [x] Spec (Device screens and input) says "button 4 = screen off/on" (done with this ticket)
- [x] Button 4 with the screen on turns the Backlight off; button 4 while the screen is off (by hand or by Screen off) or dimmed turns it on at Brightness
- [x] Wake rule while off by hand (decided by the user 2026-12-06): any input wakes it (button 4, buttons 1-3, back, the dial, a touch), and the first input only wakes, as today for Screen off, so nothing is skipped in the dark by accident; a song change, a new Connected or the Dim when idle and Screen off timers do not turn it on
- [x] The Device daemon's safety floor still lights the screen when the link to the Device app ends (ADR-0006), so a crash never leaves a dark Device
- [x] Seam 3 tests with a fake clock: off by button 4 and on again; stays off across a song change and a new Connected; a touch, a button or the dial wakes it and does nothing else; Screen off and Dim when idle behave as before when button 4 was not used
- [x] Verified by hand on the Device

**Decided (2026-12-06):** any input wakes the screen and only wakes it. Whether a button may act in the dark instead is not a setting now; it belongs to the button mapping (ticket 25) as a per-button choice. Still to decide while building: whether "off by hand" needs its own term in GLOSSARY.md, next to Screen off (the setting).

## Comments

- 2026-12-06 (Lane A): built. Fits the existing rule in `crates/device-app/src/backlight.rs`: a fact `off_by_hand` that `decide()` puts first (off, no next change); only input clears it (`BacklightControl::input`, called by `ScreenBacklight::wake`). Button 4 (`KEY_4` -> `DeviceInput::Button4` -> `DeviceAction::ToggleScreen`) turns a screen lit at the Brightness off by hand; on a dimmed or dark screen it is any other input and only lights it. It goes straight to the backlight, not through `acting`, so it is never swallowed. In the Simulator the key 4 stands in for it. Tests: unit tests in `backlight.rs`, Seam 3 tests in `tests/backlight.rs` (off and on again, stays off across a song change, a new Connected, new settings and 1000 minutes, every input only wakes it, button 4 on a Screen off or dimmed screen lights it, Dim when idle and Screen off as before), `tests/evdev.rs` for the key. Daemon safety floor unchanged; covered by `a_device_app_that_ends_with_the_screen_off_does_not_leave_it_dark` in `crates/device-daemon/tests/backlight.rs`. The spec already said "button 4 = screen off/on".
- Decided while building: "Off by hand" is its own term in GLOSSARY.md, next to Screen off.
- New build running by hand on the Device (/var/lib/tinything-dev) since 2026-12-06 20:20 UTC. Waits for the hand check: button 4 off and on, each input only waking, the real backlight going dark and back.
- 2026-12-06, user on the real Device: button 4 turns the screen off and on. The wake rule (any input only wakes) and a song change while off are still to check.
- 2026-12-06: all hand checks passed (button 4 off and on, dark across a song change, any input only wakes). Closed.
