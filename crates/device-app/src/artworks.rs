//! The Artworks the Device app holds, ready to draw, and what a Now Playing
//! can show of its Artwork.

use protocol::ArtworkId;

/// The Artworks the Device app holds: the one the Now Playing shown names
/// (`drawn`), and one other, the Artwork received last while the Now Playing
/// shown names another (an awaited one, or one that came before its Now
/// Playing), or the one shown before. The Device daemon keeps the others.
/// `T` is an Artwork decoded for drawing.
///
/// Invariant: the Artwork the Device daemon told last (sent, or reported as
/// not to be had) is always held. [`take_in`](Self::take_in) keeps it, or
/// holds it already, and showing another Artwork keeps it too
/// ([`name`](Self::name) swaps the two rather than dropping one). The
/// Device daemon tells an Artwork only when it differs from the one it told
/// last, so it would never send that one again; were it let go, a Now
/// Playing naming it would wait for it in vain until the wait ran out.
#[derive(Debug)]
pub struct Artworks<T> {
    /// The Artwork the Now Playing shown names; `None` when it names none or
    /// nothing plays.
    named: Option<ArtworkId>,
    /// The `named` Artwork when it is here; otherwise one shown before.
    drawn: Option<(ArtworkId, T)>,
    /// The other Artwork held.
    other: Option<(ArtworkId, T)>,
    /// The Artwork last reported as not to be had, or that could not be
    /// drawn.
    unavailable: Option<ArtworkId>,
}

impl<T> Default for Artworks<T> {
    fn default() -> Self {
        Self {
            named: None,
            drawn: None,
            other: None,
            unavailable: None,
        }
    }
}

/// What [`Artworks::take_in`] did with an Artwork.
#[derive(Debug, PartialEq, Eq)]
pub enum TakenIn {
    /// Drawn now and held.
    Drawn,
    /// Held already, as drawn before: not drawn again, so what shows of it
    /// stays exactly as it is.
    HeldAlready,
}

/// What the Now Playing shown can show of its Artwork.
#[derive(Debug, PartialEq, Eq)]
pub enum Shown<'a, T> {
    /// It names none.
    NoArtwork,
    Drawn(&'a T),
    /// It names one that is on its way: the empty Artwork box.
    OnItsWay,
    /// It names one that cannot be had: shown as having none.
    Unavailable,
}

impl<T> Artworks<T> {
    /// Takes in the Artwork `id` that the Device daemon sent, drawn by
    /// `draw`, unless it is held already: the Device daemon sends an Artwork
    /// again after it restarts, say. An Artwork that cannot be drawn counts
    /// as not to be had.
    pub fn take_in<E>(
        &mut self,
        id: ArtworkId,
        draw: impl FnOnce() -> Result<T, E>,
    ) -> Result<TakenIn, E> {
        if self.holds(id) {
            return Ok(TakenIn::HeldAlready);
        }
        match draw() {
            Ok(drawn) => {
                self.other = Some((id, drawn));
                self.bring_forward();
                Ok(TakenIn::Drawn)
            }
            Err(error) => {
                self.unavailable = Some(id);
                Err(error)
            }
        }
    }

    /// The Device daemon reported the Artwork `id` as not to be had.
    pub fn take_in_unavailable(&mut self, id: ArtworkId) {
        self.unavailable = Some(id);
    }

    /// Whether the Artwork `id` is neither held nor named by the Now Playing
    /// shown (where it is on its way already), nor known not to be had: a
    /// Now Playing naming it waits for it.
    pub fn lacks(&self, id: ArtworkId) -> bool {
        self.named != Some(id) && self.unavailable != Some(id) && !self.holds(id)
    }

    /// The Now Playing shown now names `id`.
    pub fn name(&mut self, id: Option<ArtworkId>) {
        self.named = id;
        self.bring_forward();
    }

    /// The Artwork the Now Playing shown names.
    pub fn named(&self) -> Option<ArtworkId> {
        self.named
    }

    /// What the Now Playing shown can show of its Artwork: never another
    /// song's.
    pub fn shown(&self) -> Shown<'_, T> {
        match (self.named, &self.drawn) {
            (None, _) => Shown::NoArtwork,
            (Some(named), Some((id, drawn))) if *id == named => Shown::Drawn(drawn),
            (named, _) if named == self.unavailable => Shown::Unavailable,
            (Some(_), _) => Shown::OnItsWay,
        }
    }

    fn holds(&self, id: ArtworkId) -> bool {
        [&self.drawn, &self.other]
            .into_iter()
            .any(|held| held.as_ref().is_some_and(|(held, _)| *held == id))
    }

    /// Makes the `named` Artwork the drawn one when it is the other one held,
    /// keeping the one drawn before as the other.
    fn bring_forward(&mut self) {
        let other_is_named = self
            .other
            .as_ref()
            .is_some_and(|(id, _)| Some(*id) == self.named);
        if other_is_named {
            std::mem::swap(&mut self.drawn, &mut self.other);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: ArtworkId = ArtworkId(1);
    const B: ArtworkId = ArtworkId(2);
    const C: ArtworkId = ArtworkId(3);

    /// Takes in `id`, drawn as `drawing`.
    fn take_in(artworks: &mut Artworks<&'static str>, id: ArtworkId, drawing: &'static str) {
        let taken = artworks.take_in(id, || Ok::<_, ()>(drawing));
        assert_eq!(taken, Ok(TakenIn::Drawn));
    }

    #[test]
    fn an_artwork_held_already_is_not_drawn_again() {
        let mut artworks = Artworks::default();
        take_in(&mut artworks, A, "a");
        artworks.name(Some(A));
        take_in(&mut artworks, B, "b");

        for id in [A, B] {
            let taken =
                artworks.take_in(id, || -> Result<&str, ()> { panic!("{id:?} drawn again") });
            assert_eq!(taken, Ok(TakenIn::HeldAlready));
        }
        assert_eq!(artworks.shown(), Shown::Drawn(&"a"));
    }

    #[test]
    fn a_now_playing_shows_only_its_own_artwork() {
        let mut artworks = Artworks::default();
        assert_eq!(artworks.shown(), Shown::NoArtwork);
        take_in(&mut artworks, A, "a");
        assert_eq!(artworks.shown(), Shown::NoArtwork);

        artworks.name(Some(B));
        assert_eq!(artworks.shown(), Shown::OnItsWay);
        take_in(&mut artworks, B, "b");
        assert_eq!(artworks.shown(), Shown::Drawn(&"b"));

        artworks.name(Some(C));
        artworks.take_in_unavailable(C);
        assert_eq!(artworks.shown(), Shown::Unavailable);
    }

    #[test]
    fn an_artwork_that_cannot_be_drawn_counts_as_unavailable() {
        let mut artworks: Artworks<&str> = Artworks::default();
        artworks.name(Some(A));

        assert_eq!(artworks.take_in(A, || Err("broken")), Err("broken"));

        assert_eq!(artworks.shown(), Shown::Unavailable);
        assert!(!artworks.lacks(A));
    }

    #[test]
    fn only_artwork_neither_held_named_nor_unavailable_is_lacking() {
        let mut artworks = Artworks::default();
        take_in(&mut artworks, A, "a");
        artworks.name(Some(B));
        artworks.take_in_unavailable(C);

        assert!(!artworks.lacks(A), "held");
        assert!(!artworks.lacks(B), "named: on its way");
        assert!(!artworks.lacks(C), "not to be had");
        assert!(artworks.lacks(ArtworkId(4)));
    }

    #[test]
    fn the_artwork_told_last_is_held_whatever_shows() {
        let mut artworks = Artworks::default();
        take_in(&mut artworks, A, "a");
        artworks.name(Some(A));
        // B arrives before its Now Playing; then A is sent again (the Device
        // daemon restarted), which makes A the one told last.
        take_in(&mut artworks, B, "b");
        assert_eq!(
            artworks.take_in(A, || Err::<&str, _>(())),
            Ok(TakenIn::HeldAlready)
        );

        artworks.name(Some(B));
        assert_eq!(artworks.shown(), Shown::Drawn(&"b"));
        assert!(!artworks.lacks(A), "A let go");
        artworks.name(Some(A));
        assert_eq!(artworks.shown(), Shown::Drawn(&"a"));
    }
}
