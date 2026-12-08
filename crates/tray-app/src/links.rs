//! The web pages the settings window links to. Its capability
//! (capabilities/settings.json) allows opening only these in the browser; a
//! test in `commands.rs` checks that each one is allowed, so a new page needs
//! an entry there.

use serde::{Serialize, Serializer};

/// The page of Zadig, the tool that binds the WinUSB driver.
///
/// The form with the closing slash is the one the webview reports for a
/// clicked link and the one the capability allows: its scope compares the
/// text of the URL.
const ZADIG_URL: &str = "https://zadig.akeo.ie/";

/// The page of TinyThing's releases, for a build that does not update
/// itself. Written as the webview reports it, like [`ZADIG_URL`]. The
/// Flash guidance downloads the OS image from below it.
pub(crate) const RELEASES_URL: &str = "https://github.com/Jan-Eric-B/tiny-thing/releases";

/// A page the settings window may open. Sent as its URL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Zadig,
    Releases,
}

impl Page {
    /// Every page; keep it in step with the variants.
    #[cfg(test)]
    pub const ALL: [Self; 2] = [Self::Zadig, Self::Releases];

    pub fn url(self) -> &'static str {
        match self {
            Self::Zadig => ZADIG_URL,
            Self::Releases => RELEASES_URL,
        }
    }
}

impl Serialize for Page {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.url())
    }
}

/// A link inside a line of text: `text` is the part of the line that opens
/// `page`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Link {
    pub text: String,
    #[serde(rename = "url")]
    pub page: Page,
}
