//! How bright the screen is: the rule that decides it ([`decide`], testable
//! with plain times), and [`ScreenBacklight`], the one owner of everything
//! around it: what the rule is told, the result shown on the window, the
//! timer that makes the screen dim or go off on time, and the word to the
//! Device daemon.
//!
//! The Device app decides because it is the one that knows about input (the
//! touch that only wakes a dark screen included), what plays and whether the
//! Device is Connected (ADR-0006). It tells the Device daemon what it chose
//! ([`Backlight`]); the Device daemon applies it to the hardware and guards it.

use crate::AppWindow;
use protocol::{Backlight, DeviceSettings};
use slint::{ComponentHandle, Timer, TimerMode};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;
use tokio::sync::watch;

/// What the rule needs to know besides the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Facts {
    /// When the Device last had a sign of life that counts against dimming
    /// and screen off: any touch, dial or button input, a song starting or
    /// stopping, a new Connected, new settings.
    last_activity: Instant,
    /// Whether anything plays (a song, playing, with the Device Connected).
    playing: bool,
    /// Since when the Device has not been Connected (No link counts as not
    /// Connected); `None` while it is.
    not_connected_since: Option<Instant>,
    /// Whether the user turned the screen off with button 4 and no input has
    /// woken it since. Only input ends it: not a song, a new Connected, new
    /// settings, nor any delay, so the Device stays dark at night.
    off_by_hand: bool,
}

/// What the screen should do, and when that changes by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Decision {
    backlight: Backlight,
    /// When the decision changes should nothing else happen before: the
    /// moment the screen dims or goes off. `None` when it will not.
    next_change: Option<Instant>,
}

/// How bright the screen is at `now`.
///
/// - Off by hand: off, until input wakes it. Nothing else changes it.
/// - Screen off when not Connected, if on: off once the Device has not been
///   Connected for its delay, counted from the later of the moment it stopped
///   being Connected and the last activity, so input while off brings the
///   screen back for one more delay.
/// - Dim when idle, if on: while nothing plays, the dim brightness (never
///   above the normal brightness) once the last activity is a delay ago.
/// - Otherwise the normal brightness.
///
/// Off wins over dimmed, dimmed over normal.
fn decide(settings: &DeviceSettings, facts: &Facts, now: Instant) -> Decision {
    if facts.off_by_hand {
        return Decision {
            backlight: Backlight::Off,
            next_change: None,
        };
    }
    let off_at = facts
        .not_connected_since
        .filter(|_| settings.screen_off.enabled)
        .map(|since| since.max(facts.last_activity) + settings.screen_off.after.duration());
    if off_at.is_some_and(|at| at <= now) {
        return Decision {
            backlight: Backlight::Off,
            next_change: None,
        };
    }
    let dim_at = (settings.dim_when_idle.enabled && !facts.playing)
        .then(|| facts.last_activity + settings.dim_when_idle.after.duration());
    let dimmed = dim_at.is_some_and(|at| at <= now);
    let brightness = if dimmed {
        settings.dim_brightness()
    } else {
        settings.brightness
    };
    Decision {
        backlight: Backlight::On(brightness),
        next_change: [off_at, dim_at.filter(|_| !dimmed)]
            .into_iter()
            .flatten()
            .min(),
    }
}

/// The settings and the facts, kept up to date as things happen.
#[derive(Debug)]
struct BacklightControl {
    settings: DeviceSettings,
    facts: Facts,
}

impl BacklightControl {
    /// A Device app that has just started at `now`: the default settings
    /// (both rules off until the Tray app sends others), not Connected.
    fn new(now: Instant) -> Self {
        Self {
            settings: DeviceSettings::default(),
            facts: Facts {
                last_activity: now,
                playing: false,
                not_connected_since: Some(now),
                off_by_hand: false,
            },
        }
    }

    /// The Tray app sent `settings`. A change shows at once, so the user sees
    /// what they set: it counts as activity.
    fn set_settings(&mut self, settings: DeviceSettings, now: Instant) {
        self.settings = settings;
        self.facts.last_activity = now;
    }

    /// Touch, dial or button input at `now`: it also wakes a screen turned off
    /// by hand.
    fn input(&mut self, now: Instant) {
        self.facts.last_activity = now;
        self.facts.off_by_hand = false;
    }

    /// Button 4 at `now`: turns a screen that is lit at the normal brightness
    /// off by hand. Pressed on a dimmed or dark screen it is any other input:
    /// it wakes the screen and nothing more.
    fn button_4(&mut self, now: Instant) {
        if self.decide(now).backlight == Backlight::On(self.settings.brightness) {
            self.facts.last_activity = now;
            self.facts.off_by_hand = true;
        } else {
            self.input(now);
        }
    }

    /// Whether something plays from `now` on. Starting or stopping counts as
    /// activity: the delay before dimming runs from the moment the music
    /// stops.
    fn playing(&mut self, playing: bool, now: Instant) {
        if playing != self.facts.playing {
            self.facts.playing = playing;
            self.facts.last_activity = now;
        }
    }

    /// Whether the Device is Connected from `now` on. A new Connected counts
    /// as activity.
    fn connected(&mut self, connected: bool, now: Instant) {
        if connected {
            if self.facts.not_connected_since.take().is_some() {
                self.facts.last_activity = now;
            }
        } else if self.facts.not_connected_since.is_none() {
            self.facts.not_connected_since = Some(now);
        }
    }

    /// How bright the screen is at `now`, and when that changes next.
    fn decide(&self, now: Instant) -> Decision {
        decide(&self.settings, &self.facts, now)
    }
}

/// What input did to the backlight ([`ScreenBacklight::wake`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Woke {
    /// The screen was lit, dimmed or not: the input is meant for what it
    /// shows, and acts as usual.
    AlreadyOn,
    /// The screen was off and this input turned it on: whoever touched the
    /// Device did not see what they touched, so the input does nothing else.
    JustWoke,
}

/// The backlight of one screen, with everything that goes with it. Lives on
/// the UI thread, like the window.
///
/// It tells the Device daemon what it chose ([`receiver`](Self::receiver))
/// and shows it on the window, where the Simulator's overlay (the window's
/// `draws-overlay`, chosen once in `main`) stands in for the hardware.
pub(crate) struct ScreenBacklight {
    window: AppWindow,
    control: RefCell<BacklightControl>,
    /// What the screen decided, for the Device daemon.
    chosen: watch::Sender<Backlight>,
    /// Dims the screen or turns it off when [`Decision::next_change`] comes.
    timer: Timer,
    /// The monotonic time, by which everything on the screen moves on.
    now: Rc<dyn Fn() -> Instant>,
    /// Told whenever the screen goes dark or is lit again
    /// ([`on_dark_changed`](Self::on_dark_changed)).
    dark_changed: RefCell<Option<Box<dyn Fn()>>>,
}

impl ScreenBacklight {
    /// The backlight of `window`, starting at the time `now` gives: at full
    /// brightness until settings say otherwise.
    pub(crate) fn new(window: &AppWindow, now: Rc<dyn Fn() -> Instant>) -> Rc<Self> {
        Rc::new(Self {
            window: window.clone_strong(),
            control: RefCell::new(BacklightControl::new(now())),
            chosen: watch::Sender::new(Backlight::default()),
            timer: Timer::default(),
            now,
            dark_changed: RefCell::new(None),
        })
    }

    /// Calls `changed` whenever the screen goes dark or is lit again, by
    /// input, button 4 or the rule's own timer; whether it is dark is the
    /// window's `screen-off` by then.
    pub(crate) fn on_dark_changed(&self, changed: impl Fn() + 'static) {
        *self.dark_changed.borrow_mut() = Some(Box::new(changed));
    }

    /// How bright the screen is meant to be, as it changes.
    pub(crate) fn receiver(&self) -> watch::Receiver<Backlight> {
        self.chosen.subscribe()
    }

    /// The Tray app sent `settings`.
    pub(crate) fn set_settings(self: &Rc<Self>, settings: DeviceSettings) {
        let now = (self.now)();
        self.control.borrow_mut().set_settings(settings, now);
        self.show();
    }

    /// Whether something plays from now on.
    pub(crate) fn playing(self: &Rc<Self>, playing: bool) {
        let now = (self.now)();
        self.control.borrow_mut().playing(playing, now);
        self.show();
    }

    /// Whether the Device is Connected from now on.
    pub(crate) fn connected(self: &Rc<Self>, connected: bool) {
        let now = (self.now)();
        self.control.borrow_mut().connected(connected, now);
        self.show();
    }

    /// Input on the Device: touch, dial or button. Lights a dimmed or dark
    /// screen, and says whether it was dark ([`Woke`]).
    pub(crate) fn wake(self: &Rc<Self>) -> Woke {
        let was_off = *self.chosen.borrow() == Backlight::Off;
        let now = (self.now)();
        self.control.borrow_mut().input(now);
        self.show();
        if was_off {
            Woke::JustWoke
        } else {
            Woke::AlreadyOn
        }
    }

    /// Button 4 on the Device: turns the screen off by hand, or wakes it.
    pub(crate) fn button_4(self: &Rc<Self>) {
        let now = (self.now)();
        self.control.borrow_mut().button_4(now);
        self.show();
    }

    /// Shows the backlight the settings, the input, what plays and the
    /// connection add up to, tells the Device daemon, and keeps it so until
    /// [`Decision::next_change`]: the screen dims or goes off on time.
    fn show(self: &Rc<Self>) {
        let now = (self.now)();
        let Decision {
            backlight,
            next_change,
        } = self.control.borrow().decide(now);
        let was_dark = self.window.get_screen_off();
        match backlight {
            Backlight::On(brightness) => {
                self.window
                    .set_backlight_percent(i32::from(brightness.get()));
                self.window.set_screen_off(false);
            }
            Backlight::Off => self.window.set_screen_off(true),
        }
        if self.window.get_screen_off() != was_dark
            && let Some(changed) = &*self.dark_changed.borrow()
        {
            changed();
        }
        self.chosen.send_if_modified(|chosen| {
            let changed = *chosen != backlight;
            if changed {
                tracing::debug!(?backlight, "backlight");
                *chosen = backlight;
            }
            changed
        });
        match next_change {
            Some(next_change) => {
                let weak = Rc::downgrade(self);
                // Restarts the timer when it is running already.
                self.timer.start(
                    TimerMode::SingleShot,
                    next_change.saturating_duration_since(now),
                    move || {
                        if let Some(this) = weak.upgrade() {
                            this.show();
                        }
                    },
                );
            }
            None => self.timer.stop(),
        }
    }
}

#[cfg(test)]
mod tests {
    // Test code fails loudly on purpose.
    #![allow(clippy::unwrap_used)]

    use super::*;
    use protocol::{Brightness, DimDelay, DimWhenIdle, ScreenOff, ScreenOffDelay};
    use std::time::Duration;

    const SECOND: Duration = Duration::from_secs(1);
    const MINUTE: Duration = Duration::from_secs(60);

    fn brightness(percent: u8) -> Brightness {
        Brightness::new(percent).unwrap()
    }

    fn on(percent: u8) -> Backlight {
        Backlight::On(brightness(percent))
    }

    /// Normal brightness `normal`; dimming (after some minutes, down to some
    /// percent) and screen off (after some minutes) each as given, or off.
    fn settings(
        normal: u8,
        dimming: Option<(u16, u8)>,
        off_minutes: Option<u16>,
    ) -> DeviceSettings {
        let (dim_minutes, dim) = dimming.unwrap_or((5, 20));
        DeviceSettings {
            brightness: brightness(normal),
            dim_when_idle: DimWhenIdle {
                enabled: dimming.is_some(),
                after: DimDelay::new(dim_minutes).unwrap(),
                brightness: brightness(dim),
            },
            screen_off: ScreenOff {
                enabled: off_minutes.is_some(),
                after: ScreenOffDelay::new(off_minutes.unwrap_or(30)).unwrap(),
            },
        }
    }

    /// Connected, nothing playing, last activity at `at`.
    fn idle(at: Instant) -> Facts {
        Facts {
            last_activity: at,
            playing: false,
            not_connected_since: None,
            off_by_hand: false,
        }
    }

    fn not_connected_since(since: Instant, last_activity: Instant) -> Facts {
        Facts {
            not_connected_since: Some(since),
            ..idle(last_activity)
        }
    }

    #[test]
    fn nothing_changes_with_both_rules_off() {
        let start = Instant::now();
        let settings = settings(70, None, None);
        let facts = not_connected_since(start, start);

        let decision = decide(&settings, &facts, start + 1000 * MINUTE);

        assert_eq!(decision.backlight, on(70));
        assert_eq!(decision.next_change, None);
    }

    #[test]
    fn the_screen_dims_exactly_when_the_delay_has_run_out() {
        let start = Instant::now();
        let settings = settings(100, Some((5, 20)), None);
        let facts = idle(start);

        let before = decide(&settings, &facts, start + 5 * MINUTE - SECOND);
        let at = decide(&settings, &facts, start + 5 * MINUTE);

        assert_eq!(before.backlight, on(100));
        assert_eq!(before.next_change, Some(start + 5 * MINUTE));
        assert_eq!(at.backlight, on(20));
        assert_eq!(at.next_change, None);
    }

    #[test]
    fn the_screen_goes_off_exactly_when_the_delay_not_connected_has_run_out() {
        let start = Instant::now();
        let settings = settings(100, None, Some(30));
        let facts = not_connected_since(start, start);

        let before = decide(&settings, &facts, start + 30 * MINUTE - SECOND);
        let at = decide(&settings, &facts, start + 30 * MINUTE);

        assert_eq!(before.backlight, on(100));
        assert_eq!(before.next_change, Some(start + 30 * MINUTE));
        assert_eq!(at.backlight, Backlight::Off);
        assert_eq!(at.next_change, None);
    }

    #[test]
    fn the_screen_off_delay_counts_from_the_later_of_losing_connected_and_the_last_input() {
        let start = Instant::now();
        let settings = settings(100, None, Some(10));
        // Not Connected from the start, input 4 minutes in.
        let facts = not_connected_since(start, start + 4 * MINUTE);

        assert_eq!(
            decide(&settings, &facts, start + 14 * MINUTE - SECOND).backlight,
            on(100)
        );
        assert_eq!(
            decide(&settings, &facts, start + 14 * MINUTE).backlight,
            Backlight::Off
        );
    }

    #[test]
    fn a_connected_device_never_goes_off() {
        let start = Instant::now();
        let settings = settings(100, None, Some(5));

        let decision = decide(&settings, &idle(start), start + 1000 * MINUTE);

        assert_eq!(decision.backlight, on(100));
        assert_eq!(decision.next_change, None);
    }

    #[test]
    fn off_wins_when_the_screen_is_due_to_dim_and_to_go_off() {
        let start = Instant::now();
        let settings = settings(100, Some((5, 20)), Some(5));
        let facts = not_connected_since(start, start);

        // Both ran out at the same moment.
        assert_eq!(
            decide(&settings, &facts, start + 5 * MINUTE).backlight,
            Backlight::Off
        );
        // Off still wins long after.
        assert_eq!(
            decide(&settings, &facts, start + 60 * MINUTE).backlight,
            Backlight::Off
        );
    }

    #[test]
    fn dimmed_comes_before_off_when_the_dim_delay_is_shorter() {
        let start = Instant::now();
        let settings = settings(100, Some((5, 20)), Some(30));
        let facts = not_connected_since(start, start);

        let normal = decide(&settings, &facts, start);
        let dimmed = decide(&settings, &facts, start + 5 * MINUTE);
        let off = decide(&settings, &facts, start + 30 * MINUTE);

        assert_eq!(normal.backlight, on(100));
        assert_eq!(normal.next_change, Some(start + 5 * MINUTE));
        assert_eq!(dimmed.backlight, on(20));
        assert_eq!(dimmed.next_change, Some(start + 30 * MINUTE));
        assert_eq!(off.backlight, Backlight::Off);
    }

    #[test]
    fn the_next_change_is_the_nearer_of_dimming_and_going_off() {
        let start = Instant::now();
        // Off comes first here.
        let settings = settings(100, Some((20, 20)), Some(5));
        let facts = not_connected_since(start, start);

        assert_eq!(
            decide(&settings, &facts, start).next_change,
            Some(start + 5 * MINUTE)
        );
    }

    #[test]
    fn nothing_dims_while_something_plays() {
        let start = Instant::now();
        let settings = settings(100, Some((5, 20)), None);
        let facts = Facts {
            playing: true,
            ..idle(start)
        };

        let decision = decide(&settings, &facts, start + 600 * MINUTE);

        assert_eq!(decision.backlight, on(100));
        assert_eq!(decision.next_change, None);
    }

    #[test]
    fn the_dim_level_is_capped_at_the_normal_brightness() {
        let start = Instant::now();
        let settings = settings(30, Some((5, 60)), None);
        let facts = idle(start);

        assert_eq!(decide(&settings, &facts, start).backlight, on(30));
        assert_eq!(
            decide(&settings, &facts, start + 5 * MINUTE).backlight,
            on(30)
        );
    }

    #[test]
    fn a_dim_level_equal_to_the_normal_brightness_is_that_brightness() {
        let start = Instant::now();
        let settings = settings(60, Some((5, 60)), None);

        assert_eq!(
            decide(&settings, &idle(start), start + 5 * MINUTE).backlight,
            on(60)
        );
    }

    #[test]
    fn new_settings_mid_dim_light_the_screen_and_start_the_delay_again() {
        let start = Instant::now();
        let mut control = BacklightControl::new(start);
        control.connected(true, start);
        control.set_settings(settings(100, Some((5, 20)), None), start);
        let dimmed_at = start + 5 * MINUTE;
        assert_eq!(control.decide(dimmed_at).backlight, on(20));

        // The user changes the normal brightness while the screen is dim.
        control.set_settings(settings(60, Some((5, 20)), None), dimmed_at);

        assert_eq!(control.decide(dimmed_at).backlight, on(60));
        assert_eq!(
            control.decide(dimmed_at + 5 * MINUTE - SECOND).backlight,
            on(60)
        );
        assert_eq!(control.decide(dimmed_at + 5 * MINUTE).backlight, on(20));
    }

    #[test]
    fn a_new_connected_lights_a_dark_screen_but_a_repeated_one_changes_nothing() {
        let start = Instant::now();
        let mut control = BacklightControl::new(start);
        control.set_settings(settings(100, None, Some(5)), start);
        assert_eq!(control.decide(start + 5 * MINUTE).backlight, Backlight::Off);

        control.connected(true, start + 6 * MINUTE);
        assert_eq!(control.decide(start + 6 * MINUTE).backlight, on(100));
        // Told again that it is Connected: no new activity.
        control.connected(true, start + 100 * MINUTE);
        control.connected(false, start + 101 * MINUTE);

        assert_eq!(
            control.decide(start + 106 * MINUTE - SECOND).backlight,
            on(100)
        );
        assert_eq!(
            control.decide(start + 106 * MINUTE).backlight,
            Backlight::Off
        );
    }

    #[test]
    fn the_delay_before_dimming_runs_from_the_moment_the_music_stops() {
        let start = Instant::now();
        let mut control = BacklightControl::new(start);
        control.connected(true, start);
        control.set_settings(settings(100, Some((5, 20)), None), start);
        control.playing(true, start);
        let stopped = start + 60 * MINUTE;
        assert_eq!(control.decide(stopped).backlight, on(100));

        control.playing(false, stopped);

        assert_eq!(
            control.decide(stopped + 5 * MINUTE - SECOND).backlight,
            on(100)
        );
        assert_eq!(control.decide(stopped + 5 * MINUTE).backlight, on(20));
    }

    #[test]
    fn off_by_hand_is_off_whatever_the_settings_and_the_time() {
        let start = Instant::now();
        let settings = settings(100, Some((5, 20)), Some(5));
        let facts = Facts {
            off_by_hand: true,
            ..idle(start)
        };

        let decision = decide(&settings, &facts, start + 1000 * MINUTE);

        assert_eq!(decision.backlight, Backlight::Off);
        assert_eq!(decision.next_change, None);
    }

    #[test]
    fn button_4_turns_a_lit_screen_off_and_input_wakes_it() {
        let start = Instant::now();
        let mut control = BacklightControl::new(start);
        control.connected(true, start);
        control.set_settings(settings(70, Some((5, 20)), None), start);

        control.button_4(start + SECOND);
        assert_eq!(control.decide(start + SECOND).backlight, Backlight::Off);
        // A song, a new Connected and new settings leave it off.
        control.playing(true, start + 2 * SECOND);
        control.connected(false, start + 3 * SECOND);
        control.connected(true, start + 4 * SECOND);
        control.set_settings(settings(70, Some((5, 20)), None), start + 5 * SECOND);
        assert_eq!(control.decide(start + 6 * SECOND).backlight, Backlight::Off);

        control.input(start + 7 * SECOND);
        assert_eq!(control.decide(start + 7 * SECOND).backlight, on(70));
    }

    #[test]
    fn button_4_on_a_dimmed_screen_only_lights_it() {
        let start = Instant::now();
        let mut control = BacklightControl::new(start);
        control.connected(true, start);
        control.set_settings(settings(70, Some((5, 20)), None), start);
        assert_eq!(control.decide(start + 5 * MINUTE).backlight, on(20));

        control.button_4(start + 5 * MINUTE);

        assert_eq!(control.decide(start + 5 * MINUTE).backlight, on(70));
    }
}
