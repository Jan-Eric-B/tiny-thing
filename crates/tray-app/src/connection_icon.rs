//! How the tray icon and its tooltip show the state of the connection to the
//! Device. Pure, so it is tested without Tauri.

use tray_core::ConnectionState;

/// How much of its opacity the icon keeps in No link, in 256ths.
const NO_LINK_OPACITY: u16 = 96;

/// What every tooltip starts with.
const APP_NAME: &str = "TinyThing";

/// The tooltip for `state`.
pub fn tooltip(state: ConnectionState) -> String {
    let state = match state {
        ConnectionState::NoLink => "No link to Device",
        ConnectionState::Link(_) => "Link, connecting to Device",
        ConnectionState::Connected => "Connected to Device",
    };
    format!("{APP_NAME}: {state}")
}

/// The tooltip once forwarding to the Device has stopped for `reason`, which
/// only a restart of the Tray app recovers from. The icon then shows No link
/// ([`icon_pixels`]): nothing is tried any more.
pub fn stopped_tooltip(reason: &str) -> String {
    format!("{APP_NAME}: {reason}, restart to retry")
}

/// The tray icon for `state`, from the app icon's `rgba` pixels (four bytes
/// a pixel): the app icon as it is while Connected, in gray while in Link,
/// and in gray and faint in No link, so the icon looks alive only while the
/// Device is.
pub fn icon_pixels(rgba: &[u8], state: ConnectionState) -> Vec<u8> {
    let opacity = match state {
        ConnectionState::Connected => return rgba.to_vec(),
        ConnectionState::Link(_) => 256,
        ConnectionState::NoLink => NO_LINK_OPACITY,
    };
    let (pixels, _partial) = rgba.as_chunks::<4>();
    pixels
        .iter()
        .flat_map(|&[r, g, b, a]| {
            let gray = luma(r, g, b);
            let alpha = u16::from(a) * opacity / 256;
            [gray, gray, gray, u8::try_from(alpha).unwrap_or(u8::MAX)]
        })
        .collect()
}

/// The brightness of an sRGB color as a gray of the same lightness, close
/// enough for an icon (Rec. 709 weights on the encoded values, in 256ths).
fn luma(r: u8, g: u8, b: u8) -> u8 {
    let weighted = 54 * u32::from(r) + 183 * u32::from(g) + 19 * u32::from(b);
    u8::try_from(weighted / 256).unwrap_or(u8::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tray_core::LinkReason;

    /// A teal pixel, a dark gray one and a transparent red one.
    const PIXELS: [u8; 12] = [0, 160, 150, 255, 40, 40, 40, 255, 255, 0, 0, 0];

    fn pixels(rgba: &[u8]) -> Vec<[u8; 4]> {
        rgba.as_chunks::<4>().0.to_vec()
    }

    fn is_gray([r, g, b, _]: [u8; 4]) -> bool {
        r == g && g == b
    }

    #[test]
    fn connected_shows_the_app_icon_as_it_is() {
        assert_eq!(icon_pixels(&PIXELS, ConnectionState::Connected), PIXELS);
    }

    #[test]
    fn link_shows_the_app_icon_in_gray() {
        let shown = pixels(&icon_pixels(
            &PIXELS,
            ConnectionState::Link(LinkReason::Attempting),
        ));

        assert!(shown.iter().copied().all(is_gray), "{shown:?}");
        let alphas: Vec<u8> = shown.iter().map(|pixel| pixel[3]).collect();
        assert_eq!(alphas, [255, 255, 0], "the shape stays");
        // The teal is lighter than the dark gray, in gray too.
        assert!(shown[0][0] > shown[1][0], "{shown:?}");
    }

    #[test]
    fn no_link_shows_the_app_icon_in_gray_and_faint() {
        let link = pixels(&icon_pixels(
            &PIXELS,
            ConnectionState::Link(LinkReason::Attempting),
        ));
        let no_link = pixels(&icon_pixels(&PIXELS, ConnectionState::NoLink));

        assert!(no_link.iter().copied().all(is_gray), "{no_link:?}");
        for (no_link, link) in no_link.iter().zip(&link) {
            assert_eq!(no_link[..3], link[..3], "the same gray");
        }
        assert!(no_link[0][3] < 128, "not faint: {no_link:?}");
        assert_eq!(no_link[2][3], 0, "transparent stays transparent");
    }

    #[test]
    fn each_state_has_a_tooltip_of_its_own_in_the_glossary_terms() {
        assert_eq!(
            tooltip(ConnectionState::NoLink),
            "TinyThing: No link to Device"
        );
        assert_eq!(
            tooltip(ConnectionState::Link(LinkReason::Attempting)),
            "TinyThing: Link, connecting to Device"
        );
        assert_eq!(
            tooltip(ConnectionState::Connected),
            "TinyThing: Connected to Device"
        );
    }

    #[test]
    fn a_stop_says_why_and_that_a_restart_retries() {
        assert_eq!(
            stopped_tooltip("Now Playing from Windows stopped"),
            "TinyThing: Now Playing from Windows stopped, restart to retry"
        );
    }
}
