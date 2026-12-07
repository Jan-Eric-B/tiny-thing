# 25: Button mapping (v1.1)

**What to build:** Every button and the dial of the Device can be given an action in the Tray app's settings, like the software of a mouse or keyboard. The Device only reports what was pressed; the Tray app decides what it means and carries it out on the computer. This is the "remapping of buttons and dial, sharing one action model" the spec puts in v1.1: it starts after v1 is done, and needs a short spec section (the action model) before its first line of code.

**Blocked by:** 12, 23. Starts after v1.

**Status:** open

Design (from the discussion on 2026-12-06, to be confirmed in the spec):

- **Triggers on the Device:** press, long press and double press of buttons 1-4, back, the dial and the top button; dial turn, and dial turn while pressed.
- **Actions on the computer (Tray app):** media (play/pause, next, previous, seek), Volume, microphone mute, a keyboard shortcut (for example Ctrl+Shift+M), start a program or open a URL.
- **Actions on the Device:** screen off/on (button 4 by default, ticket 23), switch between Now Playing and the Clock. These stay on the Device so they react at once: the Tray app sends the Device a small table of which triggers act locally, as it sends settings today.
- **Per trigger, while the screen is off:** wake only (the default, ticket 23) or act in the dark (change the Volume or skip a song without lighting the screen).
- **Defaults:** today's fixed mapping, so nothing changes for a user who never opens the page.
- **Safety:** the Device can only report triggers; what runs is set by the user in the Tray app, so a Device cannot make the computer run anything else.

- [ ] Spec section for the action model (triggers, actions, local versus computer, defaults), and GLOSSARY terms (Trigger, Action, Mapping)
- [ ] Protocol: triggers from the Device and the local-action table to the Device, in a new protocol version
- [ ] Settings window: the mapping saved with the other settings, reset to defaults; the page itself is the drawing of the Device with markers, lines and labels of ticket 26
- [ ] Seam 1 tests: each kind of action arrives as the right call on the computer (fake `MediaSource`, `VolumeControl` and a fake for shortcuts and programs); the default mapping behaves exactly as before
- [ ] Seam 3 tests: long press and double press are told apart with a fake clock; local actions act on the Device at once; the screen-off rule per trigger
- [ ] Verified by hand: a keyboard shortcut, a program start and the defaults on the real Device
