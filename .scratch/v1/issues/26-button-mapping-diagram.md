# 26: Button mapping diagram (v1.1)

**What to build:** The button mapping page of the Settings window (ticket 25) shows a drawing of the Device, the way software for a mouse or keyboard shows the device it maps. Each control on the drawing (buttons 1-4, the top button, the dial and the back button) has a line going out to its Action picker beside the drawing. Pointing at a control on the drawing, or at its picker, highlights both and the line between them, so it is always clear which picker belongs to which control. The page looks right in the light, dark and high contrast themes.

**Blocked by:** 25 (the action model, triggers and the protocol). Starts after v1.

**Status:** open

Drawing: [26-device-outline.svg](26-device-outline.svg), a line drawing by the user (2026-12-07; the original is in the untracked `temp/device-clean.svg`). It has named parts: `body`, `face`, `dial` (two circles), `round-button` (the back button below the dial), `top-buttons` (five paths: buttons 1-4 and the smaller top button above the dial) and `side-knob` (assumed not a control: drawn, not interactive; confirm). The body outline is open on the right where the dial stands out past the edge.

What the drawing needs before use (assets are meant to change):

- **Crop** the 1920x1080 canvas to the Device (about x 500-1400, y 300-770) so it scales to the window.
- **Stroke color from the theme:** `stroke="#000"` becomes `currentColor` (or a CSS variable), so the lines follow the text color in every theme.
- **Stroke width that does not scale:** at about 600 px wide a 1-unit stroke draws at 0.3 px. Use `vector-effect: non-scaling-stroke` with a fixed width (about 1.5-2 px, to be tried), with controls a little bolder than the body.
- **Hit areas:** the top buttons are 7 units tall, far too small to point at; the markers (see Design) carry the pointer and focus instead (at least 24x24 CSS px, WCAG 2.5.8).
- **Inline SVG** in the Svelte page, not an `<img>`, so CSS can style the parts and the parts can be focused.

Reference (the user's mouse software, Logitech G HUB, screenshot 2026-12-07 kept locally in `temp/`, not committed): the device drawn large in the middle on a plain background; a small round marker on every trigger point (the scroll wheel alone has five: up, down, left, right and click); from each marker a thin line runs out at an angle, then level, to a label in a column left or right of the device; the label shows the current Action, underlined, and opens the choice on click; a switch at the bottom flips all labels between two layers ("Default" and "G-Shift"). Take the pattern, not the look.

Design (to be confirmed with a prototype, see below):

- **Markers per trigger point, not per control:** a small round marker sits on each point: buttons 1-4 and the top button (one each), the back button, and three on the dial (turn left, turn right, press). Markers are the hit areas, so the thin top buttons need no enlarged shapes of their own; each marker is at least 24x24 CSS px including its padding.
- **Leader lines and labels:** from each marker a line runs at an angle, then level, to a label in a column: buttons 1-4 and the top button to the left and top, the dial and the back button to the right (the prototype decides the exact split so lines never cross). The label names the current Action ("Play/pause", "Next song", "Ctrl+Shift+M"); clicking it, or Enter on it, turns the label itself into a dropdown in the same place (decided by the user, 2026-12-07), open at once on the current Action; choosing an Action, Escape or clicking elsewhere turns it back into a label. An Action with a parameter (a shortcut, a program, a URL) shows its field below the dropdown while it is open. Lines follow the layout when the window resizes.
- **Trigger layers:** a switch below the drawing chooses which trigger the labels show: Press, Long press, Double press (and, for the dial, turn while pressed in the Long press layer, to be decided in ticket 25's action model). This replaces one picker per trigger around the drawing (about 20, too crowded).
- **Highlight, both ways:** pointing at or focusing a marker or its label colors the marker, its line, the label and the control's outline on the drawing in the highlight color. Hovering over a label (the user asked for this explicitly) lights up its button on the drawing, and hovering over a button lights up its label; while a label's picker is open, its button stays highlighted. Keyboard works as the mouse does: Tab moves through the labels in a fixed order (1, 2, 3, 4, top, dial left, dial right, dial press, back), and the focused label highlights its marker.
- **Changed from default:** a control whose mapping differs from the default is marked (a dot or bold label), and "Reset to defaults" restores today's fixed mapping.
- **Themes:** light and dark follow `prefers-color-scheme` as the window already does. High contrast (Windows contrast themes) uses `@media (forced-colors: active)` with system colors only (`CanvasText` for lines, `Highlight` and `HighlightText` for the highlighted control, `ButtonText`/`ButtonFace` for pickers); a highlight that relies on a fill alone would disappear there, so the outline also gets thicker. The rest of the Settings window has no forced-colors handling yet: check it in a contrast theme here too, and fix what breaks.
- **Accessible names:** each control on the drawing and each picker has a name from the glossary ("Button 1", "Top button", "Dial", "Back button") plus the trigger ("Button 1, long press"); the drawing itself is decorative for screen readers, the pickers carry the meaning.

- [ ] Prototype first (`mattpocock-skills:prototype`): the drawing with lines and pickers in the Settings window's size, the marker positions and the label columns settled, screenshots in light, dark and a Windows contrast theme shown to the user
- [ ] Drawing prepared: cropped, `currentColor`, non-scaling strokes, hit areas, committed under the Settings window's frontend
- [ ] Page built on ticket 25's mapping and settings: pickers, lines, highlight both ways, keyboard order, changed-from-default marks, Reset to defaults
- [ ] Pure tests: the layout puts every control's line end at its picker; the default mapping shows as unchanged
- [ ] Checked in a real browser (Playwright: hover and focus highlight, keyboard order, screenshots in light, dark and forced colors) and by hand in the Tray app's window with a Windows contrast theme

## Comments

- 2026-12-07: written at the user's request ("like software made for mouse or keyboard mappings"), from their drawing of the Device; design updated from their reference screenshot of Logitech G HUB (markers per trigger point, leader lines to labels, a layer switch).
