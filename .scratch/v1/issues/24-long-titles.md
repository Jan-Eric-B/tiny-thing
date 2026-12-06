# 24: Long titles

**What to build:** A title or artist that does not fit is shown so it can be read, without a marquee that never stops: the Device app draws with Slint's software renderer, and a constantly moving element redraws the screen every frame.

Chosen (by the user, 2026-12-06): **one slow scroll, then an ellipsis, and a tap scrolls it again.** Shortly after a song change, a title or artist too wide for its line scrolls once to its end at reading speed, then rests at its start, cut with an ellipsis. A tap on the title or the artist scrolls it once more. Frames are drawn only while it scrolls; at rest nothing moves. A tap on a dark screen only wakes it, as every touch does, and does not scroll.

The alternative, two lines with an ellipsis and no movement, stays the fallback if the scroll costs too much on the Device.

**Blocked by:** 12

**Status:** open

- [ ] Titles with no spaces (Japanese, Chinese, Korean) break between characters and end in an ellipsis, as Latin titles do
- [ ] Layout of Now Playing unchanged for titles that fit on one line
- [ ] Seam 3 tests with a fake clock: a short title does not scroll; a long Latin title scrolls once after a song change and then rests with an ellipsis; a long CJK title likewise; a tap on the title or the artist scrolls it once more; a tap while the screen is dark only wakes it; a song change during a scroll starts over with the new title
- [ ] CPU use during and after the scroll measured on the Device and noted, and no redraws once it rests (if the scroll costs too much, fall back to two lines with an ellipsis and say why)
- [ ] Verified by hand on the Device with a long Latin and a long CJK title
