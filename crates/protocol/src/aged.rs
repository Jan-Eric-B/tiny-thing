use crate::{Clock, NowPlaying};
use std::time::Duration;

/// What a receiver moves on by itself from the moment it arrives, on its own
/// monotonic clock: the position of [`NowPlaying`] and the wall time of a
/// [`Clock`].
pub trait Aged {
    /// This `elapsed` after it was sent.
    #[must_use]
    fn aged(self, elapsed: Duration) -> Self;
}

impl Aged for NowPlaying {
    fn aged(self, elapsed: Duration) -> Self {
        Self::aged(self, elapsed)
    }
}

impl Aged for Clock {
    fn aged(self, elapsed: Duration) -> Self {
        Self::aged(self, elapsed)
    }
}
