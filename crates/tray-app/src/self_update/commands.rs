//! What the settings window sees of the Tray app's own updates: the view it
//! follows and the commands it calls.

use super::SelfUpdate;
use crate::commands::{CommandError, destroyed};
use serde::Serialize;
use std::future::Future;
use std::pin::pin;
use tauri::ipc::Channel;
use tauri::{State as Managed, WebviewWindow};
use tokio::sync::watch;
use tray_core::self_update::{self, Policy, State};

/// Where the Tray app's own update stands, as the settings window shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfUpdateView {
    /// The running version of the Tray app.
    pub running: String,
    pub state: SelfUpdateState,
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
