//! How the tray icon and its tooltip show the state of the connection to the
//! Device. Pure, so it is tested without Tauri.

use tray_core::app_update::AppUpdateProgress;
use tray_core::guidance::GuidanceKind;
use tray_core::{ConnectionState, LinkReason};

/// How much of its opacity the icon keeps in No link, in 256ths.
const NO_LINK_OPACITY: u16 = 96;

/// What every tooltip starts with.
const APP_NAME: &str = "TinyThing";

/// The tooltip for `state` and the App update `progress`: an App update under
/// way shows in place of the state, except without a link (the progress may
/// be a moment behind a connection that just ended).
pub fn tooltip(state: ConnectionState, progress: AppUpdateProgress) -> String {
    let shown = match (state, progress) {
        (ConnectionState::NoLink, _) => "No link to Device".to_owned(),
        (_, AppUpdateProgress::Sending { version, percent }) => {
            format!("Updating Device app to {version} ({} %)", percent.get())
        }
        (_, AppUpdateProgress::Checking { .. }) => "Checking new Device app".to_owned(),
        (ConnectionState::Link(LinkReason::Attempting), _) => {
            "Link, connecting to Device".to_owned()
        }
        // No session will start (the Device runs another protocol version);
        // only a Device update gets through.
        (ConnectionState::Link(LinkReason::UpdateChannel { .. }), _) => {
            "Link, Device runs another version".to_owned()
        }
        (ConnectionState::Connected, _) => "Connected to Device".to_owned(),
    };
    format!("{APP_NAME}: {shown}")
}

/// `tooltip` with a line for the guidance the plugged-in Car Thing calls for,
/// if any. Toasts from a program that is not installed can be suppressed, so
/// the tooltip is the channel that always shows it.
pub fn with_guidance(tooltip: String, guidance: Option<GuidanceKind>) -> String {
    let line = match guidance {
        None => return tooltip,
        Some(GuidanceKind::EnterRecoveryMode) => {
            "Car Thing found: open Settings to put it into recovery mode"
        }
        Some(GuidanceKind::Flash) => "Car Thing in recovery mode: open Settings to flash it",
    };
    format!(
        "{tooltip}
{line}"
    )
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
    #![allow(clippy::unwrap_used)]

    use super::*;
    use protocol::{Percent, ProtocolVersion, RollbackReason, SoftwareVersion};
    use tray_core::app_update::UpdateFailure;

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
        let idle = AppUpdateProgress::Idle;
        assert_eq!(
            tooltip(ConnectionState::NoLink, idle),
            "TinyThing: No link to Device"
        );
        assert_eq!(
            tooltip(ConnectionState::Link(LinkReason::Attempting), idle),
            "TinyThing: Link, connecting to Device"
        );
        assert_eq!(
            tooltip(ConnectionState::Connected, idle),
            "TinyThing: Connected to Device"
        );
    }

    #[test]
    fn a_link_that_carries_only_the_update_channel_says_so() {
        // Not "connecting": the Device speaks another protocol version and no
        // session will start, but the Device app can be updated.
        let state = ConnectionState::Link(LinkReason::UpdateChannel {
            device_protocol: ProtocolVersion(99),
            device_version: SoftwareVersion::new(9, 0, 0),
        });
        assert_eq!(
            tooltip(state, AppUpdateProgress::Idle),
            "TinyThing: Link, Device runs another version"
        );
    }

    #[test]
    fn an_app_update_being_sent_shows_its_version_and_percentage() {
        let sending = AppUpdateProgress::Sending {
            version: SoftwareVersion::new(0, 3, 0),
            percent: Percent::new(45).unwrap(),
        };
        assert_eq!(
            tooltip(ConnectionState::Connected, sending),
            "TinyThing: Updating Device app to 0.3.0 (45 %)"
        );
    }

    #[test]
    fn a_device_app_on_trial_is_being_checked() {
        let checking = AppUpdateProgress::Checking {
            version: SoftwareVersion::new(0, 3, 0),
        };
        assert_eq!(
            tooltip(ConnectionState::Connected, checking),
            "TinyThing: Checking new Device app"
        );
    }

    #[test]
    fn an_app_update_shows_over_either_kind_of_link_with_a_session_or_without() {
        let checking = AppUpdateProgress::Checking {
            version: SoftwareVersion::new(0, 3, 0),
        };
        let update_channel = ConnectionState::Link(LinkReason::UpdateChannel {
            device_protocol: ProtocolVersion(99),
            device_version: SoftwareVersion::new(9, 0, 0),
        });
        assert_eq!(
            tooltip(update_channel, checking),
            "TinyThing: Checking new Device app"
        );
    }

    #[test]
    fn an_app_update_that_is_over_or_failed_leaves_the_tooltip_to_the_state() {
        let done = AppUpdateProgress::Done {
            version: SoftwareVersion::new(0, 3, 0),
        };
        let failed = AppUpdateProgress::Failed {
            version: SoftwareVersion::new(0, 3, 0),
            kept: Some(SoftwareVersion::new(0, 2, 0)),
            reason: UpdateFailure::RolledBack(RollbackReason::Crashed),
        };
        for progress in [done, failed] {
            assert_eq!(
                tooltip(ConnectionState::Connected, progress),
                "TinyThing: Connected to Device"
            );
        }
    }

    #[test]
    fn without_a_link_there_is_no_app_update_to_show() {
        // The connection ended mid-update: the progress may be a moment behind.
        let checking = AppUpdateProgress::Checking {
            version: SoftwareVersion::new(0, 3, 0),
        };
        assert_eq!(
            tooltip(ConnectionState::NoLink, checking),
            "TinyThing: No link to Device"
        );
    }

    #[test]
    fn a_stop_says_why_and_that_a_restart_retries() {
        assert_eq!(
            stopped_tooltip("Now Playing from Windows stopped"),
            "TinyThing: Now Playing from Windows stopped, restart to retry"
        );
    }

    #[test]
    fn a_tooltip_without_guidance_is_left_as_it_is() {
        let shown = tooltip(ConnectionState::Connected, AppUpdateProgress::Idle);
        assert_eq!(with_guidance(shown.clone(), None), shown);
    }

    #[test]
    fn guidance_adds_a_line_that_points_to_the_settings() {
        let shown = with_guidance(
            tooltip(ConnectionState::NoLink, AppUpdateProgress::Idle),
            Some(GuidanceKind::Flash),
        );
        assert_eq!(
            shown,
            "TinyThing: No link to Device
Car Thing in recovery mode: open Settings to flash it"
        );
        let shown = with_guidance(
            tooltip(ConnectionState::NoLink, AppUpdateProgress::Idle),
            Some(GuidanceKind::EnterRecoveryMode),
        );
        assert_eq!(
            shown,
            "TinyThing: No link to Device
Car Thing found: open Settings to put it into recovery mode"
        );
    }

    #[test]
    fn a_tooltip_with_guidance_fits_the_127_characters_windows_shows() {
        let versions = SoftwareVersion::new(255, 255, 255);
        let updating = AppUpdateProgress::Sending {
            version: versions,
            percent: Percent::new(100).unwrap(),
        };
        let states = [
            ConnectionState::NoLink,
            ConnectionState::Link(LinkReason::Attempting),
            ConnectionState::Connected,
        ];
        for state in states {
            for progress in [AppUpdateProgress::Idle, updating] {
                for kind in [GuidanceKind::EnterRecoveryMode, GuidanceKind::Flash] {
                    let shown = with_guidance(tooltip(state, progress), Some(kind));
                    assert!(shown.encode_utf16().count() <= 127, "{shown}");
                }
            }
        }
    }
}
