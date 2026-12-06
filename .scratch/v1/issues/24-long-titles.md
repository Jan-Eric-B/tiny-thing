# 24: Long titles

**What to build:** A title or artist that does not fit is shown so it can be read, without a marquee that never stops: the Device app draws with Slint's software renderer, and a constantly moving element redraws the screen every frame.

Two options:

- **Two lines with an ellipsis** (recommended): the title wraps onto at most two lines and ends in an ellipsis; the artist stays one line with an ellipsis. Nothing moves, so it costs nothing after the song change.
- **One slow scroll after a song change:** a title too wide for its line scrolls once to its end, shortly after the song change, then rests at the start with an ellipsis. It costs frames only during the scroll, but needs a CPU measurement on the Device.

**Blocked by:** 12

**Status:** open

- [ ] Option chosen and noted here (two lines with an ellipsis unless the Device shows a reason against it)
- [ ] Titles with no spaces (Japanese, Chinese, Korean) break between characters and end in an ellipsis, as Latin titles do
- [ ] Layout of Now Playing unchanged for titles that fit on one line
- [ ] Seam 3 tests: a short title on one line; a long Latin title on two lines with an ellipsis; a long CJK title likewise; a long artist on one line with an ellipsis
- [ ] If the scroll is chosen: CPU use during and after the scroll measured on the Device and noted, and no redraws once it rests
- [ ] Verified by hand on the Device with a long Latin and a long CJK title
