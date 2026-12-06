# 24: Long titles

**What to build:** A title or artist that does not fit is shown so it can be read, without a marquee that never stops: the Device app draws with Slint's software renderer, and a constantly moving element redraws the screen every frame.

Chosen (by the user, 2026-12-06): **one slow scroll, then an ellipsis, and a tap scrolls it again.** Shortly after a song change, a title or artist too wide for its line scrolls once to its end at reading speed, then rests at its start, cut with an ellipsis. A tap on the title or the artist scrolls it once more. Frames are drawn only while it scrolls; at rest nothing moves. A tap on a dark screen only wakes it, as every touch does, and does not scroll.

The alternative, two lines with an ellipsis and no movement, stays the fallback if the scroll costs too much on the Device.

**Blocked by:** 12

**Status:** done

- [x] Titles with no spaces (Japanese, Chinese, Korean) break between characters and end in an ellipsis, as Latin titles do
- [x] Layout of Now Playing unchanged for titles that fit on one line
- [x] Seam 3 tests with a fake clock: a short title does not scroll; a long Latin title scrolls once after a song change and then rests with an ellipsis; a long CJK title likewise; a tap on the title or the artist scrolls it once more; a tap while the screen is dark only wakes it; a song change during a scroll starts over with the new title
- [x] CPU use during and after the scroll measured on the Device and noted, and no redraws once it rests (if the scroll costs too much, fall back to two lines with an ellipsis and say why)
- [x] Verified by hand on the Device with a long Latin and a long CJK title

## Comments

- 2026-12-06 (Lane A): built as chosen (scroll once, then ellipsis; the two-line fallback was not needed). Slint draws and animates: `ScrollingLine` in `ui/app.slint` (one line, elided at rest, the whole text moved at `Motion.scroll-speed`, 100 px/s, while `scrolling`, `animate x` only while scrolling so the jump back is not animated). Rust decides when: `src/line_scroll.rs` (`LineScroll`, one per line): 2 s after a new title or artist (`SCROLL_START_DELAY`) it scrolls if the text is too wide, rests 1.5 s at the end (`SCROLL_END_HOLD`), then back to the start, cut. A tap on the line scrolls it once more (a tap while it scrolls changes nothing). It scrolls only while the line can be seen: `Screen` holds the one fact "Now Playing shown and lit" (`show_lines_seen`, fed by the Clock screen and by a hook on `ScreenBacklight` whenever the screen goes dark or is lit) and passes it to both lines. Going unseen stops a running scroll (button 4, back to the Clock, Screen off by itself); a long line that changed while unseen keeps its scroll owed and scrolls once, 2 s after it is first seen (orchestrator decision on review item 4). A tap on a dark screen only wakes, as every touch on a dark screen. The same song reported again does not restart it. One line with an ellipsis covers titles without spaces: elide cuts between characters. Tests: `tests/long_titles.rs` (25, Seam 3 with a fake clock kept with Slint's mocked time, Latin, Japanese, Chinese, Korean, artist, taps, song changes, dark screen, Clock, a scroll stopped by button 4, the Clock and Screen off, a scroll owed while dark or on the Clock and done once seen, a CJK scroll that moves by the whole overflow, layout of a title that fits unchanged at 704 px wide, no active animation at rest).
- CPU on the Device (2026-12-06, release build, `fake-now-playing` with a title of 88 Latin characters, no progress bar, sampled from /proc every second): 0 ticks before the scroll, about 23-24 ticks a second (about 24 % of one of the 4 cores, about 6 % of the whole CPU) during the scroll of about 11 s, then 0 again from the moment it rests (20 s watched): no redraws at rest. The song-change fade costs about the same per second. Judged acceptable: a burst of seconds per song or tap, nothing at rest.
- Waits for the hand check: a long Latin and a long CJK title on the Device (reading speed, the ellipsis, a tap on the title and on the artist).
- 2026-12-06: all hand checks passed (long Latin and CJK titles scroll once then ellipsis, a tap scrolls again, button 4 or back stops a scroll). Closed.
