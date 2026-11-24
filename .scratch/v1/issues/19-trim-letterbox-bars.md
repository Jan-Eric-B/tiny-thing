# 19: Trim letterbox bars from Artwork

**What to build:** Artwork that comes with bars baked into the image (YouTube Shorts: a portrait video inside a 16:9 thumbnail with black bars left and right; also letterboxed video thumbnails) is cropped to its content before the Tray app scales it, so the Device shows the picture itself, and the Backdrop and Accent are made from the picture, not the bars.

**Blocked by:** 05

**Status:** open

- [ ] Artwork pipeline: before scaling, trim rows and columns at the edges that are one uniform color (near-black and also other solid colors, within a small tolerance for compression noise)
- [ ] Trims only clear bars: a minimum bar width (for example 4 % of the side), the same on both sides within a tolerance, and never more than leaves a sensible picture (for example at least 30 % of the side); otherwise the image is used as it is
- [ ] Tests on images: a Shorts-style 16:9 image with a 9:16 picture in the middle is cropped to the picture; a letterboxed 4:3 image is cropped top and bottom; a cover with a genuinely dark edge (a black cover, a dark photo with a light center) is not cropped; noise in the bars within the tolerance still trims
- [ ] The Artwork id still identifies the content as received (so the cache and "ask only for what the Device lacks" behave as before)
- [ ] Verified by hand with a YouTube Short in the browser

## Comments

**2026-11-24, found while checking 07 by hand.** YouTube Shorts in the browser show on the Device with bars left and right. The browser hands Windows a 16:9 thumbnail with the portrait video in the middle, so the bars are part of the image; the 05 pipeline keeps the image whole and undistorted by design, so it shows them. They also darken the Backdrop at the edges and can pull the Accent toward gray.
