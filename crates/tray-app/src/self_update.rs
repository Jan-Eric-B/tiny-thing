//! The Tray app's own updates (ticket 16): the service that carries out the
//! decisions of [`tray_core::self_update::Policy`] with an [`Updater`], keeps
//! the pending update ([`PendingStore`]), and the settings window's commands
//! for it.
//!
//! The service ([`service`]) owns the policy. It checks at start and every
//! [`CHECK_INTERVAL`](tray_core::self_update::CHECK_INTERVAL) (while checks
//! are on), downloads a newer release in the background, keeps it as the
//! pending update and installs it on "Install now" or at the next start,
//! which happens in [`start`] before it returns, so before the shell shows
//! anything. Installing consumes the pending update and records the attempt
//! first ([`PendingStore::take`]): an installer that fails after the process
//! ended shows at the next start and never installs at a start again.
//! Nothing installs while a Device update is being sent ([`DeviceUpdates`],
//! read at the moment of the install).
//!
//! The updater is behind the [`Updater`] trait: the real one is the Tauri
//! updater plugin ([`tauri_updater`]), the tests use a fake.

/// Registered by their path: `#[tauri::command]`'s helper macros do not
/// follow a `pub use`.
pub mod commands;
pub mod menu;
mod pending;
mod service;
pub mod tauri_updater;
#[cfg(test)]
mod tests;

pub use pending::PendingStore;

use commands::{SelfUpdateState, SelfUpdateView};
use protocol::{Percent, SoftwareVersion};
use std::future::Future;
use tokio::sync::{mpsc, watch};
use tray_core::app_update::AppUpdateProgress;
use tray_core::os_update::OsUpdateProgress;

/// A release GitHub Releases offers: the release manifest (`latest.json`)
/// that names the installer and holds its signature, and the version it
/// states.
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    version: SoftwareVersion,
    manifest: serde_json::Value,
}

impl Release {
    /// The release `manifest` describes. Its version is read as the updater
    /// plugin reads it: `version` (or `name`), with or without a leading `v`.
    pub fn from_manifest(manifest: serde_json::Value) -> Result<Self, UpdaterError> {
        let stated = manifest
            .get("version")
            .or_else(|| manifest.get("name"))
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| UpdaterError("the release manifest names no version".to_owned()))?;
        let version = stated
            .trim_start_matches('v')
            .parse::<SoftwareVersion>()
            .map_err(|error| UpdaterError(format!("the release version {stated}: {error}")))?;
        Ok(Self { version, manifest })
    }

    pub fn version(&self) -> SoftwareVersion {
        self.version
    }

    pub fn manifest(&self) -> &serde_json::Value {
        &self.manifest
    }
}

/// Why the updater could not check, download or install.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct UpdaterError(pub String);

/// What checks, downloads and installs the Tray app's updates.
pub trait Updater: Send + Sync + 'static {
    /// Asks for a release newer than the running version: `None` when there
    /// is none.
    fn check(&self) -> impl Future<Output = Result<Option<Release>, UpdaterError>> + Send;

    /// Downloads the installer of `release` and checks its signature,
    /// calling `progress` as the share downloaded grows.
    fn download(
        &self,
        release: &Release,
        progress: impl FnMut(Percent) + Send,
    ) -> impl Future<Output = Result<Vec<u8>, UpdaterError>> + Send;

    /// Checks `installer`'s signature against `release` and launches it. On
    /// success the process ends (the installer restarts the Tray app), so
    /// `Ok` is only seen by a fake; an error says why it was not launched.
    fn install(&self, release: &Release, installer: Vec<u8>) -> Result<(), UpdaterError>;
}

/// The Device updates of the connection, read when an install is about to
/// start: the Tray app quitting for an installer would cut a Device update
/// off.
#[derive(Debug, Clone)]
pub struct DeviceUpdates {
    pub app: watch::Receiver<AppUpdateProgress>,
    pub os: watch::Receiver<OsUpdateProgress>,
}

impl DeviceUpdates {
    /// Whether a Device update needs the Tray app now: an App update being
    /// sent, or an OS update being sent, installed or restarted into (the
    /// Device reports the end of it only after its reboot).
    pub fn sending(&self) -> bool {
        let app = matches!(*self.app.borrow(), AppUpdateProgress::Sending { .. });
        let os = matches!(
            *self.os.borrow(),
            OsUpdateProgress::Sending { .. }
                | OsUpdateProgress::Installing { .. }
                | OsUpdateProgress::Restarting { .. }
        );
        app || os
    }
}

/// The handle of the self-update service: what the commands and the shell
/// tell it, and the state it shows. Dropping every handle ends the service.
#[derive(Debug, Clone)]
pub struct SelfUpdate {
    inputs: Option<mpsc::UnboundedSender<Input>>,
    view: watch::Receiver<SelfUpdateView>,
}

/// What the handle tells the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Input {
    CheckNow,
    InstallNow,
    ChecksToggled(bool),
}

/// Why the self-update service did not take a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("this build of TinyThing does not update itself")]
    Unavailable,
    #[error("the update service has stopped")]
    Stopped,
}

impl SelfUpdate {
    /// The handle of a build that does not update itself: it shows
    /// [`SelfUpdateState::Unavailable`] and its commands fail.
    pub fn unavailable(running: SoftwareVersion) -> Self {
        let (_, view) = watch::channel(SelfUpdateView {
            running: running.to_string(),
            state: SelfUpdateState::Unavailable,
        });
        Self { inputs: None, view }
    }

    /// The state, now and as it changes.
    pub fn view(&self) -> watch::Receiver<SelfUpdateView> {
        self.view.clone()
    }

    /// "Check now": works with checks off too.
    pub fn check_now(&self) -> Result<(), Refused> {
        self.send(Input::CheckNow)
    }

    /// "Install now": installs a downloaded update unless a Device update is
    /// being sent; the Tray app then ends and the installer restarts it.
    pub fn install_now(&self) -> Result<(), Refused> {
        self.send(Input::InstallNow)
    }

    /// The user turned the update checks on or off.
    pub fn checks_toggled(&self, checks: bool) -> Result<(), Refused> {
        self.send(Input::ChecksToggled(checks))
    }

    fn send(&self, input: Input) -> Result<(), Refused> {
        let inputs = self.inputs.as_ref().ok_or(Refused::Unavailable)?;
        inputs.send(input).map_err(|_| Refused::Stopped)
    }
}

/// Starts the self-update service for the Tray app `running`, with update
/// checks on or off (`checks`), the pending update in `pending` and the
/// connection's Device updates (`devices`). A pending update installs before
/// this returns, unless its version failed to install before: on success
/// the process ends there. Must be called inside a Tokio runtime.
pub async fn start<U: Updater>(
    updater: U,
    pending: PendingStore,
    running: SoftwareVersion,
    checks: bool,
    devices: DeviceUpdates,
) -> SelfUpdate {
    let (service, jobs) = service::Service::start(updater, pending, running, checks, devices).await;
    let view = service.view();
    let (inputs, received) = mpsc::unbounded_channel();
    tokio::spawn(service.run(received, jobs));
    SelfUpdate {
        inputs: Some(inputs),
        view,
    }
}
