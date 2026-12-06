//! Seam 3 (Slint testing backend): while the Device is not Connected to the
//! Tray app, the screen says so with a calm hint, also before the first word
//! from the Device daemon.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use device_app::AppWindow;
use device_app::screen::Screen;
use i_slint_backend_testing::ElementHandle;
use protocol::local::DaemonMessage;
use slint::ComponentHandle;

const HINT: &str = "Not connected";

fn shows_hint(window: &AppWindow) -> bool {
    ElementHandle::find_by_accessible_label(window, HINT)
        .next()
        .is_some()
}

fn screen() -> (AppWindow, Screen) {
    device_app::fonts::install_repo_fonts().unwrap();
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().unwrap();
    let screen = Screen::new(&window, |_| {});
    window.show().unwrap();
    (window, screen)
}

#[test]
fn a_device_app_that_has_heard_nothing_yet_says_it_is_not_connected() {
    let (window, _screen) = screen();

    assert!(shows_hint(&window));
}

#[test]
fn the_hint_shows_while_the_device_is_not_connected() {
    let (window, screen) = screen();

    screen.show(DaemonMessage::Connected(true));
    assert!(!shows_hint(&window));

    screen.show(DaemonMessage::Connected(false));
    assert!(shows_hint(&window));

    screen.show(DaemonMessage::Connected(true));
    assert!(!shows_hint(&window));
}
