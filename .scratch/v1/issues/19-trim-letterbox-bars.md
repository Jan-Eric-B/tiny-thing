# 19: Trim letterbox bars from Artwork

**What to build:** Artwork that comes with bars baked into the image (YouTube Shorts: a portrait video inside a 16:9 thumbnail with black bars left and right; also letterboxed video thumbnails) is cropped to its content before the Tray app scales it, so the Device shows the picture itself, and the Backdrop and Accent are made from the picture, not the bars.

**Blocked by:** 05

**Status:** done

- [x] Artwork pipeline: before scaling, trim rows and columns at the edges that are one uniform color (near-black and also other solid colors, within a small tolerance for compression noise)
- [x] Trims only clear bars: a minimum bar width (for example 4 % of the side), the same on both sides within a tolerance, and never more than leaves a sensible picture (for example at least 30 % of the side); otherwise the image is used as it is
- [x] Tests on images: a Shorts-style 16:9 image with a 9:16 picture in the middle is cropped to the picture; a letterboxed 4:3 image is cropped top and bottom; a cover with a genuinely dark edge (a black cover, a dark photo with a light center) is not cropped; noise in the bars within the tolerance still trims
- [x] The Artwork id still identifies the content as received (so the cache and "ask only for what the Device lacks" behave as before)
- [x] Verified by hand with a YouTube Short in the browser

## Comments

**2026-11-24, found while checking 07 by hand.** YouTube Shorts in the browser show on the Device with bars left and right. The browser hands Windows a 16:9 thumbnail with the portrait video in the middle, so the bars are part of the image; the 05 pipeline keeps the image whole and undistorted by design, so it shows them. They also darken the Backdrop at the edges and can pull the Accent toward gray.

**2026-11-29, implementation.**

- Decided: the trim is one small module, `tray-core/src/artwork/letterbox.rs` (`trim_bars`), run in `prepare_source` on the decoded image before anything else, so the scaled Artwork, the Backdrop and the Accent all come from the picture. Columns and rows are judged on their own; the Tray app and the protocol are unchanged.
- Only an Artwork that is not nearly square is trimmed: its sides must differ by more than `MIN_ASPECT_DIFFERENCE_PERCENT` (10 %) of the longer one. Covers are square and bars come from 16:9 and 4:3 video thumbnails, so a black cover with a large light center or a logo in the middle is never cut down to it.
- A bar is a run of columns (or rows) from the edge inwards, each of one color: every pixel within `COLOR_TOLERANCE` (12 per channel) of the line's mean, and the line within the same tolerance of the outermost line. Trimmed only when the bars on both ends have the same color (within the tolerance), are each at least `MIN_BAR_PERCENT` (4 %) of the side, differ in width by at most `SYMMETRY_PERCENT` (2 %) of the side, and at least `MIN_PICTURE_PERCENT` (30 %) of the side is left. Each bar is cut at its own width. Anything else keeps the image whole, as before. The scan of a bar stops where it would leave less than 30 %, and the second bar is only looked at when the first is wide enough, so a solid image is left after a few lines.
- The Artwork id is still made from the bytes as received (plus the pipeline version), so the cache and "ask only for what the Device lacks" behave as before. `PIPELINE_VERSION` is raised from 2 to 3, because the same image now gives different pixels: a Device that kept Artwork from an older Tray app asks again once.
- Changed an existing test: `non_square_artwork_is_shown_whole_and_undistorted` drew a black frame 6.25 % wide on all four sides, which is exactly a clear bar and is now trimmed. Its frame is now 2.8 % and 3.3 % wide (under the minimum bar), so it still checks that a thin frame is shown whole; the old frame is the fixture of the new test `a_black_frame_on_all_four_sides_is_trimmed_on_both_axes`.
- GLOSSARY: new terms Bar and Trim.
- Tests: 15 unit tests in `letterbox.rs` assert exact crop rectangles (Shorts-style, letterboxed 4:3, bars on all four sides, bars of other solid colors, noise within and beyond the tolerance, bar widths just inside and outside the 2 % symmetry and the 4 % minimum, 30 % left just over and just under, a bar on one side, bars of different colors, a solid image, a square cover with a light center or a logo, and the 10 % aspect boundary) and that the image is unchanged where it is not trimmed. 6 Seam 1 tests (`tray-core/tests/artwork.rs`): a Short, a letterboxed 4:3 image and a frame on all four sides each give the Artwork, Backdrop and Accent of the picture sent alone; a JPEG Short trims to within a few pixels (the blur at the picture's edge may leave a few pixels of bar); a square black cover with a logo is not trimmed; the id of a trimmed image is stable and differs from the id of the picture sent alone. The thresholds were checked by changing each one: every change fails a unit test.
- Open (decide after the hand check with a real Short): a line counts as one color only if all its pixels are; letting it count at about 99 % of the pixels would tolerate a stray pixel or a burst of compression noise. Also open: one reference color for the whole bar instead of the line-to-line comparison.
- Seen while testing: a non-square cover that is mostly one color with a picture of at least 30 % of each side in the middle is trimmed to that picture; that follows the ticket's rule.

Not verified by hand yet: a YouTube Short in the browser (the last item above). Only tests ran.
- 2026-12-06: verified by hand by the user: Shorts with black bars show without them. Known limitation, accepted by the user: some Shorts get artwork where the bars are a blurred, zoomed copy of the video itself instead of a flat color; that is not a Bar (not uniform), so it is not trimmed. Telling a blurred fill from picture content would need image analysis that could cut real content; not planned. Closed.
- 2026-12-06, idea from the user (not planned yet): make trimming Bars optional, a switch in the Settings window (default on). Also test later with Instagram Reels and TikTok in the browser, whose artwork may come with bars or a blurred fill like some Shorts.
