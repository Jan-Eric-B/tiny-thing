# 18: Calm song changes

**What to build:** A song change looks like one change on the Device, not a burst of them. The Tray core settles a burst of updates from the player into one Now Playing, and the Device app crossfades the Artwork and Backdrop when a song changes, so hovering over YouTube thumbnails or switching between players no longer flickers.

**Blocked by:** 05, 06

**Status:** open

- [ ] Tray core: a new song is held back briefly (about 150 ms, named constant) until its Artwork is read, and the burst of title, playback and Artwork updates goes out as one Now Playing; if the Artwork takes longer, the song goes out without waiting further (as today)
- [ ] The previous song's Artwork is never shown under the new title (seam 1 test with a fake `MediaSource` that reports the YouTube sequence below)
- [ ] Play/pause on an unchanged song still goes out at once (no added delay for controls)
- [ ] Device app: Artwork, Backdrop and Accent crossfade on a song change (about 200-300 ms); title and artist fade with them; play/pause, Volume and progress do not animate
- [ ] Crossfade cost checked in the Simulator, and noted for the real Device (12): the Superbird renders in software, so if a full-screen fade is too heavy there, fade only the Artwork
- [ ] Verified by hand: hovering over several YouTube thumbnails in a row, and switching between Spotify and TIDAL

## Comments

**2026-11-24, found while checking 07 by hand.**

The Tray app's media trace while hovering over YouTube thumbnails (one browser Media session, app id `22EB8429C9C8096C`) shows each hover as a burst within about 50 ms:

1. new title, Paused, no Artwork read yet: goes out with the previous song's Artwork (the rule from 05 that keeps the old image under a new title while players such as TIDAL report the title first)
2. Playing
3. about 30-60 ms later, the new thumbnail

and on leaving the thumbnail, Paused. So the Device shows the new title over the old video's thumbnail and Backdrop, then swaps both a moment later: two hard changes per hover. Hover previews are real playback as far as Windows is concerned, so they are not filtered out; the goal is that each one looks calm. Switching between Spotify and TIDAL looked fine by hand but gets the same crossfade.

Open question: whether a hover preview should replace what the Device shows at all (for example, ignore a song in the same Media session that never plays longer than a few seconds). Not part of this ticket: it would delay real song changes, and Windows gives no "preview" flag.
