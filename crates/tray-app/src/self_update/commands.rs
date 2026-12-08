//! What the settings window sees of the Tray app's own updates: the view it
//! follows and the commands it calls.

use super::SelfUpdate;
use crate::commands::{CommandError, destroyed};
use crate::links::{Link, Page};
use serde::Serialize;
use std::future::Future;
use std::pin::pin;
use tauri::ipc::Channel;
use tauri::{State as Managed, WebviewWindow};
use tokio::sync::watch;
use tray_core::self_update::{self, Policy, State};

/// Where the Tray app update stands, as the settings window shows it: the
/// state, worded here in `line` (with `link` inside it, if any) so the window
/// only shows the words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfUpdateView {
    /// The running version of the Tray app.
    pub running: String,
    pub state: SelfUpdateState,
    /// The state in plain words.
    pub line: String,
    /// A link whose text is part of `line`.
    pub link: Option<Link>,
    /// Whether "Check now" would start a check (the policy's rule).
    pub can_check_now: bool,
}

impl SelfUpdateView {
    /// The view of `state` while the Tray app `running` runs.
    pub fn new(running: String, state: SelfUpdateState, can_check_now: bool) -> Self {
        let (line, link) = words(&state);
        Self {
            running,
            state,
            line,
            link,
            can_check_now,
        }
    }

    /// The view of `policy`; `failure` says why it failed, when it has.
    pub fn of(running: String, policy: &Policy, failure: &str) -> Self {
        Self::new(
            running,
            SelfUpdateState::of(policy, failure),
            policy.can_check_now(),
        )
    }

    /// The view of a build that does not update itself.
    pub fn unavailable(running: String) -> Self {
        Self::new(running, SelfUpdateState::Unavailable, false)
    }
}

/// The words of `state`, for the TinyThing updates section.
fn words(state: &SelfUpdateState) -> (String, Option<Link>) {
    let line = match state {
        SelfUpdateState::Unavailable => {
            let link = Link {
                text: "releases page".to_owned(),
                page: Page::Releases,
            };
            let line = format!(
                "This build of TinyThing does not update itself. To get updates, install TinyThing from its {}.",
                link.text
            );
            return (line, Some(link));
        }
        SelfUpdateState::Idle => "Not checked yet.".to_owned(),
        SelfUpdateState::Checking => "Checking for updates...".to_owned(),
        SelfUpdateState::UpToDate => "TinyThing is up to date.".to_owned(),
        SelfUpdateState::Downloading { version, percent } => {
            format!("Downloading {version} ({percent} %).")
        }
        SelfUpdateState::Ready { version, .. } => format!("{version} is ready."),
        SelfUpdateState::Installing { version } => {
            format!("Installing {version}. TinyThing restarts.")
        }
        SelfUpdateState::Failed { step, message } => {
            let what = match step {
                FailedStep::Check => "Could not check for updates",
                FailedStep::Download => "Could not download the update",
                FailedStep::Install => "Could not install the update",
            };
            format!("{what}: {message}")
        }
    };
    (line, None)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SelfUpdateState {
    /// This build does not update itself: a debug build, or one built
    /// without the release configuration (no updater key).
    Unavailable,
    /// Checks are off and nothing was asked.
    Idle,
    Checking,
    UpToDate,
    Downloading {
        version: String,
        percent: u8,
    },
    /// Downloaded; installs on "Install now" or at the next start (not at a
    /// start after its own install failed). `can_install` is false while a
    /// Device update is being sent.
    Ready {
        version: String,
        can_install: bool,
    },
    /// The installer is being launched; the Tray app ends and restarts.
    Installing {
        version: String,
    },
    /// The last check, download or install failed; the next tick or "Check
    /// now" tries again. `message` is one short sentence; the details are in
    /// the log.
    Failed {
        step: FailedStep,
        message: String,
    },
}

/// What failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FailedStep {
    Check,
    Download,
    Install,
}

impl SelfUpdateState {
    /// The state of `policy`; `failure` says why it failed, when it has.
    pub fn of(policy: &Policy, failure: &str) -> Self {
        match policy.state() {
            State::Idle => Self::Idle,
            State::Checking => Self::Checking,
            State::UpToDate => Self::UpToDate,
            State::Downloading { version, progress } => Self::Downloading {
                version: version.to_string(),
                percent: progress.get(),
            },
            State::Ready(version) => Self::Ready {
                version: version.to_string(),
                can_install: policy.can_install(),
            },
            State::Installing(version) => Self::Installing {
                version: version.to_string(),
            },
            State::Failed(step) => Self::Failed {
                step: match step {
                    self_update::FailedStep::Check => FailedStep::Check,
                    self_update::FailedStep::Download => FailedStep::Download,
                    self_update::FailedStep::Install => FailedStep::Install,
                },
                message: failure.to_owned(),
            },
        }
    }
}

/// Sends the self-update state through `on_update` at once and on every
/// change, until the settings window is destroyed. P4b's Settings section and
/// tray menu item follow it.
#[tauri::command]
pub async fn watch_self_update(
    window: WebviewWindow,
    self_update: Managed<'_, SelfUpdate>,
    on_update: Channel<SelfUpdateView>,
) -> Result<(), CommandError> {
    stream_view(
        self_update.view(),
        |view| on_update.send(view).is_ok(),
        destroyed(&window),
    )
    .await;
    Ok(())
}

/// "Check now" (works with checks off too); what it finds shows in
/// [`watch_self_update`]. Fails in a build that does not update itself and
/// once the service has stopped.
#[tauri::command]
pub async fn check_now(self_update: Managed<'_, SelfUpdate>) -> Result<(), CommandError> {
    Ok(self_update.check_now()?)
}

/// "Install now": installs the downloaded update unless a Device update is
/// being sent (then nothing happens; the state says `canInstall: false`).
/// The Tray app ends and the installer restarts it. Fails like
/// [`check_now`].
#[tauri::command]
pub async fn install_now(self_update: Managed<'_, SelfUpdate>) -> Result<(), CommandError> {
    Ok(self_update.install_now()?)
}

/// Calls `send` with the view now and on every change, until `send` returns
/// false, `gone` completes or the service has ended.
pub(super) async fn stream_view(
    mut view: watch::Receiver<SelfUpdateView>,
    mut send: impl FnMut(SelfUpdateView) -> bool,
    gone: impl Future<Output = ()>,
) {
    let mut gone = pin!(gone);
    loop {
        let current = view.borrow_and_update().clone();
        if !send(current) {
            return;
        }
        tokio::select! {
            () = &mut gone => return,
            changed = view.changed() => {
                if changed.is_err() {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(state: SelfUpdateState) -> SelfUpdateView {
        SelfUpdateView::new("0.2.0".to_owned(), state, true)
    }

    #[test]
    fn each_state_has_its_line() {
        let cases = [
            (SelfUpdateState::Idle, "Not checked yet."),
            (SelfUpdateState::Checking, "Checking for updates..."),
            (SelfUpdateState::UpToDate, "TinyThing is up to date."),
            (
                SelfUpdateState::Downloading {
                    version: "0.3.0".into(),
                    percent: 40,
                },
                "Downloading 0.3.0 (40 %).",
            ),
            (
                SelfUpdateState::Ready {
                    version: "0.3.0".into(),
                    can_install: false,
                },
                "0.3.0 is ready.",
            ),
            (
                SelfUpdateState::Installing {
                    version: "0.3.0".into(),
                },
                "Installing 0.3.0. TinyThing restarts.",
            ),
            (
                SelfUpdateState::Failed {
                    step: FailedStep::Check,
                    message: "No connection.".into(),
                },
                "Could not check for updates: No connection.",
            ),
            (
                SelfUpdateState::Failed {
                    step: FailedStep::Download,
                    message: "No connection.".into(),
                },
                "Could not download the update: No connection.",
            ),
            (
                SelfUpdateState::Failed {
                    step: FailedStep::Install,
                    message: "0.3.0 did not install.".into(),
                },
                "Could not install the update: 0.3.0 did not install.",
            ),
        ];
        for (state, line) in cases {
            let view = view(state);
            assert_eq!(view.line, line, "{:?}", view.state);
            assert_eq!(view.link, None, "{:?}", view.state);
        }
    }

    #[test]
    fn a_build_that_does_not_update_itself_links_to_the_releases_page() {
        let view = SelfUpdateView::unavailable("0.2.0".to_owned());
        assert_eq!(view.state, SelfUpdateState::Unavailable);
        assert_eq!(
            view.line,
            "This build of TinyThing does not update itself. To get updates, install TinyThing from its releases page."
        );
        assert_eq!(
            view.link,
            Some(Link {
                text: "releases page".to_owned(),
                page: Page::Releases,
            })
        );
        assert!(!view.can_check_now);
    }

    /// The settings window shows the link in place of its words in the line.
    #[test]
    fn a_link_is_part_of_its_line() {
        let view = SelfUpdateView::unavailable("0.2.0".to_owned());
        let link = view.link.expect("a link");
        assert_eq!(view.line.matches(&link.text).count(), 1);
    }

    #[test]
    fn the_view_reaches_the_window_with_its_line_link_and_whether_check_now_works() {
        let json = serde_json::to_value(SelfUpdateView::unavailable("0.2.0".to_owned())).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "running": "0.2.0",
                "state": { "kind": "unavailable" },
                "line": "This build of TinyThing does not update itself. To get updates, install TinyThing from its releases page.",
                "link": { "text": "releases page", "url": "https://github.com/Jan-Eric-B/tiny-thing/releases" },
                "canCheckNow": false,
            })
        );
    }
}
