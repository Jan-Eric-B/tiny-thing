//! A title or an artist too wide for its line: when it scrolls. It rests cut
//! with an ellipsis; shortly after a song change it scrolls once to its end
//! at reading speed ([`Motion::scroll_speed`](crate::Motion)), rests there a
//! moment, and goes back to its start, cut again. A tap scrolls it once more.
//! Frames are drawn only while it scrolls (the software renderer redraws a
//! moving line on every frame), so at rest the Device does nothing.
//!
//! It scrolls only while it can be seen: a scroll stops when the screen goes
//! dark or the Clock screen shows, and a new text that came while it could
//! not be seen waits until it can, then scrolls once as after a song change.
//!
//! Slint draws and animates the line; this decides when it scrolls.

use crate::AppWindow;
use slint::{Timer, TimerMode};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

/// How long a new song's line rests at its start before it scrolls, so the
/// start can be read first.
pub const SCROLL_START_DELAY: Duration = Duration::from_secs(2);

/// How long a scrolled line rests at its end before it goes back.
pub const SCROLL_END_HOLD: Duration = Duration::from_millis(1500);

/// Which line of Now Playing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Line {
    Title,
    Artist,
}

/// The scrolling of one line of the window. Lives on the UI thread.
pub(crate) struct LineScroll {
    window: AppWindow,
    line: Line,
    /// Ends the rest at the start, then the scroll with its rest at the end.
    timer: Timer,
    /// Whether the line can be seen: the screen is lit and shows Now
    /// Playing.
    seen: Cell<bool>,
    /// Whether the text has not had its scroll since it changed.
    owed: Cell<bool>,
}

impl LineScroll {
    /// The line of `window`, seen until [`seen`](Self::seen) says otherwise.
    pub(crate) fn new(window: &AppWindow, line: Line) -> Rc<Self> {
        use slint::ComponentHandle;
        Rc::new(Self {
            window: window.clone_strong(),
            line,
            timer: Timer::default(),
            seen: Cell::new(true),
            owed: Cell::new(false),
        })
    }

    /// The line shows another text: whatever it did stops, and the new text
    /// is owed its scroll, which starts after [`SCROLL_START_DELAY`] once the
    /// line is seen.
    pub(crate) fn text_changed(self: &Rc<Self>) {
        self.rest();
        self.owed.set(true);
        if self.seen.get() {
            self.wait_to_scroll();
        }
    }

    /// Whether the line can be seen from now on. Hidden, it stops where it
    /// is; seen again with a text still owed its scroll, it waits
    /// [`SCROLL_START_DELAY`] and scrolls.
    pub(crate) fn seen(self: &Rc<Self>, seen: bool) {
        if self.seen.replace(seen) == seen {
            return;
        }
        if !seen {
            self.rest();
        } else if self.owed.get() {
            self.wait_to_scroll();
        }
    }

    /// The line was tapped: it scrolls now, once more, unless it scrolls
    /// already or cannot be seen.
    pub(crate) fn tapped(self: &Rc<Self>) {
        if self.seen.get() && !self.scrolling() {
            self.scroll();
        }
    }

    /// Scrolls the line after [`SCROLL_START_DELAY`].
    fn wait_to_scroll(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.timer
            .start(TimerMode::SingleShot, SCROLL_START_DELAY, move || {
                if let Some(this) = weak.upgrade() {
                    this.scroll();
                }
            });
    }

    /// Scrolls the line once, when it is too wide. Called only while it is
    /// seen.
    fn scroll(self: &Rc<Self>) {
        self.owed.set(false);
        let time = self.scroll_time();
        if time.is_zero() {
            return;
        }
        self.set_scrolling(true);
        let weak = Rc::downgrade(self);
        // Restarts the timer when it is running already.
        self.timer
            .start(TimerMode::SingleShot, time + SCROLL_END_HOLD, move || {
                if let Some(this) = weak.upgrade() {
                    this.rest();
                }
            });
    }

    /// Stops the line where it is and puts it back at its start.
    fn rest(&self) {
        self.timer.stop();
        self.set_scrolling(false);
    }

    fn scrolling(&self) -> bool {
        match self.line {
            Line::Title => self.window.get_title_scrolling(),
            Line::Artist => self.window.get_artist_scrolling(),
        }
    }

    fn set_scrolling(&self, scrolling: bool) {
        match self.line {
            Line::Title => self.window.set_title_scrolling(scrolling),
            Line::Artist => self.window.set_artist_scrolling(scrolling),
        }
    }

    /// How long the line takes to scroll to its end; zero when it fits.
    fn scroll_time(&self) -> Duration {
        let millis = match self.line {
            Line::Title => self.window.get_title_scroll_time(),
            Line::Artist => self.window.get_artist_scroll_time(),
        };
        Duration::from_millis(u64::try_from(millis).unwrap_or(0))
    }
}
